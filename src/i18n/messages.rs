//! Dialogs, notices and status lines with values filled in.

use super::{plain_strings, t, tf, Lang, Noun};
use crate::core::imaging::ImageSummary;
use crate::core::types::{format_bytes, RecoverSummary};

plain_strings! {
    plain_messages;

    volume_blocked_title {
        en: "This drive can't be read directly",
        tr: "Sürücü doğrudan okunamıyor",
        de: "Dieses Laufwerk kann nicht direkt gelesen werden",
        es: "Esta unidad no se puede leer directamente",
        pt: "Não é possível ler esta unidade diretamente",
        fr: "Ce lecteur ne peut pas être lu directement",
        ru: "Этот диск нельзя прочитать напрямую",
    }

    volume_blocked_accept {
        en: "Scan through a temporary snapshot",
        tr: "Geçici gölge kopya ile tara",
        de: "Über temporäre Schattenkopie scannen",
        es: "Analizar mediante instantánea temporal",
        pt: "Verificar por cópia de sombra temporária",
        fr: "Analyser via un cliché temporaire",
        ru: "Сканировать через временный снимок",
    }

    volume_blocked_cancel {
        en: "Cancel",
        tr: "Vazgeç",
        de: "Abbrechen",
        es: "Cancelar",
        pt: "Cancelar",
        fr: "Annuler",
        ru: "Отмена",
    }

    volume_blocked_working {
        en: "Taking a temporary snapshot...",
        tr: "Geçici gölge kopya oluşturuluyor...",
        de: "Temporäre Schattenkopie wird erstellt...",
        es: "Creando instantánea temporal...",
        pt: "Criando cópia de sombra temporária...",
        fr: "Création d'un cliché temporaire...",
        ru: "Создание временного снимка...",
    }

    // Goes into the "(…)" of `volume_blocked_failed`.
    volume_blocked_declined {
        en: "no snapshot was wanted",
        tr: "gölge kopya istenmedi",
        de: "es wurde keine Schattenkopie gewünscht",
        es: "no se quiso crear una instantánea",
        pt: "a cópia de sombra não foi solicitada",
        fr: "aucun cliché n'a été demandé",
        ru: "снимок не был запрошен",
    }

    crash_dialog_graphics {
        en: "OpenRecover could not start its graphics. The graphics driver must support OpenGL 2.0 or newer. Update the graphics driver from your PC or graphics card maker and try again.",
        tr: "OpenRecover grafik arayüzünü başlatamadı. Ekran kartı sürücüsünün OpenGL 2.0 veya üstünü desteklemesi gerekiyor. Sürücüyü bilgisayarınızın ya da ekran kartınızın üreticisinden güncelleyip tekrar deneyin.",
        de: "OpenRecover konnte die Grafikausgabe nicht starten. Der Grafiktreiber muss OpenGL 2.0 oder neuer unterstützen. Aktualisieren Sie den Grafiktreiber beim Hersteller Ihres PCs oder Ihrer Grafikkarte und versuchen Sie es erneut.",
        es: "OpenRecover no ha podido iniciar los gráficos. El controlador gráfico debe ser compatible con OpenGL 2.0 o posterior. Actualízalo desde el fabricante de tu PC o de tu tarjeta gráfica y vuelve a intentarlo.",
        pt: "O OpenRecover não conseguiu iniciar os gráficos. O driver de vídeo precisa ser compatível com OpenGL 2.0 ou superior. Atualize o driver pelo fabricante do seu PC ou da placa de vídeo e tente novamente.",
        fr: "OpenRecover n'a pas pu démarrer l'affichage graphique. Le pilote graphique doit prendre en charge OpenGL 2.0 ou une version plus récente. Mettez-le à jour auprès du fabricant de votre PC ou de votre carte graphique, puis réessayez.",
        ru: "OpenRecover не смог запустить графику. Видеодрайвер должен поддерживать OpenGL 2.0 или новее. Обновите драйвер с сайта производителя компьютера или видеокарты и повторите попытку.",
    }

    crash_dialog_error {
        en: "OpenRecover ran into an error and has to close.",
        tr: "OpenRecover bir hatayla karşılaştı ve kapanması gerekiyor.",
        de: "In OpenRecover ist ein Fehler aufgetreten, die App muss beendet werden.",
        es: "OpenRecover ha encontrado un error y tiene que cerrarse.",
        pt: "O OpenRecover encontrou um erro e precisa ser fechado.",
        fr: "OpenRecover a rencontré une erreur et doit se fermer.",
        ru: "В OpenRecover произошла ошибка, и программа будет закрыта.",
    }

    crash_dialog_details {
        en: "Technical details:",
        tr: "Teknik ayrıntılar:",
        de: "Technische Details:",
        es: "Detalles técnicos:",
        pt: "Detalhes técnicos:",
        fr: "Détails techniques :",
        ru: "Технические сведения:",
    }

    crash_dialog_question {
        en: "Press Ctrl+C to copy this message. Nothing is sent automatically.\n\nOpen the GitHub issues page to report the problem?",
        tr: "Bu iletiyi kopyalamak için Ctrl+C tuşlarına basın. Hiçbir şey kendiliğinden gönderilmez.\n\nSorunu bildirmek için GitHub issues sayfası açılsın mı?",
        de: "Mit Strg+C kopieren Sie diese Meldung. Es wird nichts automatisch gesendet.\n\nDie GitHub-Issues-Seite öffnen, um das Problem zu melden?",
        es: "Pulsa Ctrl+C para copiar este mensaje. No se envía nada automáticamente.\n\n¿Abrir la página de incidencias de GitHub para informar del problema?",
        pt: "Pressione Ctrl+C para copiar esta mensagem. Nada é enviado automaticamente.\n\nAbrir a página de issues do GitHub para relatar o problema?",
        fr: "Appuyez sur Ctrl+C pour copier ce message. Rien n'est envoyé automatiquement.\n\nOuvrir la page des issues GitHub pour signaler le problème ?",
        ru: "Нажмите Ctrl+C, чтобы скопировать это сообщение. Ничего не отправляется автоматически.\n\nОткрыть страницу GitHub Issues, чтобы сообщить о проблеме?",
    }

    resume_title {
        en: "Unfinished scan found",
        tr: "Yarım kalmış bir tarama var",
        de: "Unvollständiger Scan gefunden",
        es: "Hay un análisis sin terminar",
        pt: "Há uma varredura incompleta",
        fr: "Analyse inachevée détectée",
        ru: "Найдено незавершённое сканирование",
    }

    resume_start_over {
        en: "Start over",
        tr: "Baştan başla",
        de: "Neu beginnen",
        es: "Empezar de nuevo",
        pt: "Recomeçar",
        fr: "Recommencer",
        ru: "Начать заново",
    }

    resume_cancel {
        en: "Cancel",
        tr: "Vazgeç",
        de: "Abbrechen",
        es: "Cancelar",
        pt: "Cancelar",
        fr: "Annuler",
        ru: "Отмена",
    }

    resume_unsafe_title {
        en: "Progress can't be saved on this drive",
        tr: "İlerleme bu sürücüye kaydedilemez",
        de: "Fortschritt kann auf diesem Laufwerk nicht gespeichert werden",
        es: "No se puede guardar el progreso en esta unidad",
        pt: "Não é possível salvar o progresso nesta unidade",
        fr: "La progression ne peut pas être enregistrée sur ce lecteur",
        ru: "Ход сканирования нельзя сохранить на этом диске",
    }

    resume_unsafe_body {
        en: "A deep scan saves its progress every 30 seconds so it can be continued later. The usual folder is on the drive you are scanning, and writing there can overwrite deleted files. Choose a folder on another drive, or scan without saving progress. To continue an earlier scan, choose the same folder again.",
        tr: "Derin tarama, sonra kaldığı yerden devam edebilmek için ilerlemesini 30 saniyede bir kaydeder. Her zamanki klasör taradığınız sürücüde ve oraya yazmak silinmiş dosyaların üzerine yazabilir. Başka bir sürücüde klasör seçin ya da ilerlemeyi kaydetmeden tarayın. Önceki bir taramaya devam etmek için aynı klasörü yeniden seçin.",
        de: "Ein Tiefenscan speichert alle 30 Sekunden seinen Fortschritt, damit er später fortgesetzt werden kann. Der übliche Ordner liegt auf dem gescannten Laufwerk, und Schreiben dorthin kann gelöschte Dateien überschreiben. Wählen Sie einen Ordner auf einem anderen Laufwerk oder scannen Sie ohne Speichern. Um einen früheren Scan fortzusetzen, wählen Sie denselben Ordner erneut.",
        es: "Un análisis profundo guarda su progreso cada 30 segundos para poder continuarlo después. La carpeta habitual está en la unidad que está analizando y escribir en ella puede sobrescribir archivos eliminados. Elija una carpeta en otra unidad o analice sin guardar el progreso. Para continuar un análisis anterior, elija de nuevo la misma carpeta.",
        pt: "A verificação profunda salva o progresso a cada 30 segundos para que possa ser continuada depois. A pasta habitual fica na unidade que você está verificando, e gravar nela pode sobrescrever arquivos excluídos. Escolha uma pasta em outra unidade ou verifique sem salvar o progresso. Para continuar uma verificação anterior, escolha a mesma pasta novamente.",
        fr: "L'analyse approfondie enregistre sa progression toutes les 30 secondes pour pouvoir être reprise plus tard. Le dossier habituel se trouve sur le lecteur analysé, et y écrire peut écraser des fichiers supprimés. Choisissez un dossier sur un autre lecteur, ou analysez sans enregistrer la progression. Pour reprendre une analyse précédente, choisissez de nouveau le même dossier.",
        ru: "Глубокое сканирование каждые 30 секунд сохраняет ход работы, чтобы его можно было продолжить позже. Обычная папка находится на сканируемом диске, и запись в неё может затереть удалённые файлы. Выберите папку на другом диске или сканируйте без сохранения. Чтобы продолжить прежнее сканирование, снова выберите ту же папку.",
    }

    resume_choose_folder {
        en: "Choose a folder on another drive",
        tr: "Başka sürücüde klasör seç",
        de: "Ordner auf anderem Laufwerk wählen",
        es: "Elegir carpeta en otra unidad",
        pt: "Escolher pasta em outra unidade",
        fr: "Choisir un dossier sur un autre lecteur",
        ru: "Выбрать папку на другом диске",
    }

    resume_without_saving {
        en: "Scan without saving progress",
        tr: "İlerlemeyi kaydetmeden tara",
        de: "Ohne Speichern scannen",
        es: "Analizar sin guardar el progreso",
        pt: "Verificar sem salvar o progresso",
        fr: "Analyser sans enregistrer",
        ru: "Сканировать без сохранения",
    }

    resume_folder_on_source {
        en: "That folder is on the drive being scanned. Choose one on another drive.",
        tr: "Bu klasör taranan sürücüde. Başka bir sürücüden seçin.",
        de: "Dieser Ordner liegt auf dem gescannten Laufwerk. Wählen Sie einen auf einem anderen.",
        es: "Esa carpeta está en la unidad analizada. Elija una de otra unidad.",
        pt: "Essa pasta está na unidade verificada. Escolha uma em outra unidade.",
        fr: "Ce dossier se trouve sur le lecteur analysé. Choisissez-en un sur un autre lecteur.",
        ru: "Эта папка находится на сканируемом диске. Выберите папку на другом.",
    }

    write_refused {
        en: "Not saved: that location is on the drive being recovered. Choose another drive.",
        tr: "Kaydedilmedi: bu konum kurtarılan sürücüde. Başka bir sürücü seçin.",
        de: "Nicht gespeichert: Dieser Ort liegt auf dem Laufwerk, das wiederhergestellt wird. Wählen Sie ein anderes.",
        es: "No se ha guardado: esa ubicación está en la unidad que se está recuperando. Elija otra.",
        pt: "Não foi salvo: esse local está na unidade em recuperação. Escolha outra.",
        fr: "Non enregistré\u{a0}: cet emplacement est sur le lecteur à récupérer. Choisissez-en un autre.",
        ru: "Не сохранено: это место находится на восстанавливаемом диске. Выберите другой.",
    }

    unknown_drive_warning {
        en: "OpenRecover can't tell whether this location is on the drive being recovered (Storage Spaces, dynamic disks and network folders hide it). Writing there could overwrite deleted files.",
        tr: "OpenRecover bu konumun kurtarılan sürücüde olup olmadığını anlayamıyor (Depolama Alanları, dinamik diskler ve ağ klasörleri bunu gizler). Oraya yazmak silinmiş dosyaların üzerine yazabilir.",
        de: "OpenRecover kann nicht feststellen, ob dieser Ort auf dem Laufwerk liegt, das wiederhergestellt wird (Speicherplätze, dynamische Datenträger und Netzwerkordner verbergen das). Schreiben dorthin könnte gelöschte Dateien überschreiben.",
        es: "OpenRecover no puede saber si esta ubicación está en la unidad que se recupera (los Espacios de almacenamiento, los discos dinámicos y las carpetas de red lo ocultan). Escribir ahí podría sobrescribir archivos eliminados.",
        pt: "O OpenRecover não consegue saber se este local está na unidade em recuperação (Espaços de Armazenamento, discos dinâmicos e pastas de rede escondem isso). Gravar ali pode sobrescrever arquivos excluídos.",
        fr: "OpenRecover ne peut pas savoir si cet emplacement se trouve sur le lecteur à récupérer (les espaces de stockage, les disques dynamiques et les dossiers réseau le masquent). Y écrire pourrait écraser des fichiers supprimés.",
        ru: "OpenRecover не может определить, находится ли это место на восстанавливаемом диске (дисковые пространства, динамические диски и сетевые папки это скрывают). Запись туда может затереть удалённые файлы.",
    }

    write_anyway_question {
        en: "Write there anyway?",
        tr: "Yine de oraya yazılsın mı?",
        de: "Trotzdem dorthin schreiben?",
        es: "¿Escribir ahí de todos modos?",
        pt: "Gravar ali mesmo assim?",
        fr: "Écrire là quand même\u{a0}?",
        ru: "Всё равно записать туда?",
    }

    opt_low_power {
        en: "Low power (slower, less CPU)",
        tr: "Düşük güç (daha yavaş, daha az işlemci)",
        de: "Stromsparen (langsamer, weniger CPU)",
        es: "Bajo consumo (más lento, menos CPU)",
        pt: "Baixo consumo (mais lento, menos CPU)",
        fr: "Mode économe (plus lent, moins de processeur)",
        ru: "Экономный режим (медленнее, меньше нагрузка на ЦП)",
    }

    time_left_under_minute {
        en: "Less than a minute left",
        tr: "Bir dakikadan az kaldı",
        de: "Noch weniger als eine Minute",
        es: "Queda menos de un minuto",
        pt: "Falta menos de um minuto",
        fr: "Moins d’une minute restante",
        ru: "Осталось меньше минуты",
    }

    trim_notice {
        en: "This drive is an SSD with TRIM: deleted files are usually wiped within minutes, so a scan may find little or nothing. A shadow copy of the drive, if there is one, is the best chance.",
        tr: "Bu sürücü TRIM açık bir SSD: silinen dosyalar genelde dakikalar içinde sıfırlanır, bu yüzden tarama çok az şey bulabilir ya da hiçbir şey bulamayabilir. Sürücünün bir gölge kopyası varsa en iyi şans odur.",
        de: "Dieses Laufwerk ist eine SSD mit TRIM: Gelöschte Dateien sind meist nach Minuten geleert, ein Scan findet daher vielleicht wenig oder nichts. Eine Schattenkopie des Laufwerks ist, falls vorhanden, die beste Chance.",
        es: "Esta unidad es un SSD con TRIM: los archivos eliminados suelen borrarse en minutos, así que el análisis puede encontrar poco o nada. Una instantánea de la unidad, si existe, es la mejor opción.",
        pt: "Esta unidade é um SSD com TRIM: arquivos excluídos costumam ser apagados em minutos, então a verificação pode achar pouco ou nada. Uma cópia de sombra da unidade, se houver, é a melhor chance.",
        fr: "Ce lecteur est un SSD avec TRIM\u{a0}: les fichiers supprimés sont généralement effacés en quelques minutes, l’analyse peut donc trouver peu ou rien. Un cliché instantané du lecteur, s’il existe, est la meilleure chance.",
        ru: "Это SSD с TRIM: удалённые файлы обычно стираются за считанные минуты, поэтому сканирование может найти мало или ничего. Лучший шанс — теневая копия диска, если она есть.",
    }

    empty_why {
        en: "Why this can happen",
        tr: "Neden olabilir",
        de: "Mögliche Ursachen",
        es: "Por qué puede pasar",
        pt: "Por que isso acontece",
        fr: "Causes possibles",
        ru: "Возможные причины",
    }

    empty_next {
        en: "What to try next",
        tr: "Sırada ne denenebilir",
        de: "Nächste Schritte",
        es: "Qué probar ahora",
        pt: "O que tentar agora",
        fr: "Que faire ensuite",
        ru: "Что попробовать дальше",
    }

    empty_reason_trim {
        en: "TRIM: the drive has already wiped the space of the deleted files.",
        tr: "TRIM: sürücü silinen dosyaların alanını çoktan sıfırladı.",
        de: "TRIM: Das Laufwerk hat den Platz der gelöschten Dateien bereits geleert.",
        es: "TRIM: la unidad ya borró el espacio de los archivos eliminados.",
        pt: "TRIM: a unidade já apagou o espaço dos arquivos excluídos.",
        fr: "TRIM\u{a0}: le lecteur a déjà effacé l’espace des fichiers supprimés.",
        ru: "TRIM: диск уже стёр место, занятое удалёнными файлами.",
    }

    empty_reason_reused {
        en: "New files have been written over the deleted ones.",
        tr: "Silinen dosyaların üzerine yeni dosyalar yazıldı.",
        de: "Neue Dateien haben die gelöschten überschrieben.",
        es: "Se han escrito archivos nuevos sobre los eliminados.",
        pt: "Novos arquivos foram gravados sobre os excluídos.",
        fr: "De nouveaux fichiers ont écrasé les fichiers supprimés.",
        ru: "Поверх удалённых файлов записаны новые.",
    }

    empty_reason_records {
        en: "The drive was formatted, or the file system no longer lists the files.",
        tr: "Sürücü biçimlendirildi ya da dosya sistemi artık bu dosyaları listelemiyor.",
        de: "Das Laufwerk wurde formatiert, oder das Dateisystem führt die Dateien nicht mehr.",
        es: "La unidad se formateó o el sistema de archivos ya no registra los archivos.",
        pt: "A unidade foi formatada ou o sistema de arquivos já não lista os arquivos.",
        fr: "Le lecteur a été formaté, ou le système de fichiers ne répertorie plus les fichiers.",
        ru: "Диск отформатирован, или файловая система больше не знает об этих файлах.",
    }

    empty_next_deep {
        en: "Deep Scan reads the whole drive and finds files by their content (names are lost).",
        tr: "Derin Tarama tüm sürücüyü okur ve dosyaları içeriğinden bulur (adlar kaybolur).",
        de: "Der Tiefenscan liest das ganze Laufwerk und findet Dateien am Inhalt (ohne Namen).",
        es: "El análisis profundo lee toda la unidad y encuentra archivos por su contenido (sin nombres).",
        pt: "A verificação profunda lê a unidade inteira e acha arquivos pelo conteúdo (sem nomes).",
        fr: "L’analyse approfondie lit tout le lecteur et retrouve les fichiers par leur contenu (sans les noms).",
        ru: "Глубокое сканирование читает весь диск и находит файлы по содержимому (без имён).",
    }

    empty_next_shadow {
        en: "Look for a shadow copy (restore point) of the drive on the start screen; it needs administrator rights.",
        tr: "Ana ekranda sürücünün gölge kopyasına (geri yükleme noktası) bakın; yönetici hakkı gerekir.",
        de: "Suchen Sie auf der Startseite nach einer Schattenkopie (Wiederherstellungspunkt); dafür sind Administratorrechte nötig.",
        es: "Busque en la pantalla inicial una instantánea (punto de restauración) de la unidad; requiere permisos de administrador.",
        pt: "Procure na tela inicial uma cópia de sombra (ponto de restauração) da unidade; requer administrador.",
        fr: "Cherchez sur l’écran d’accueil un cliché instantané (point de restauration) du lecteur\u{a0}; il faut les droits d’administrateur.",
        ru: "Поищите на главном экране теневую копию (точку восстановления) диска; нужны права администратора.",
    }

    empty_next_image {
        en: "If the drive is failing, save a disk image first and scan the image.",
        tr: "Sürücü arızalıysa önce disk imajı alın ve imajı tarayın.",
        de: "Ist das Laufwerk defekt, erstellen Sie zuerst ein Abbild und scannen Sie dieses.",
        es: "Si la unidad está fallando, guarde primero una imagen de disco y analícela.",
        pt: "Se a unidade está falhando, salve primeiro uma imagem de disco e verifique a imagem.",
        fr: "Si le lecteur est défaillant, créez d’abord une image disque et analysez-la.",
        ru: "Если диск неисправен, сначала сделайте образ и сканируйте его.",
    }

    btn_virtual_raid {
        en: "Virtual RAID",
        tr: "Sanal RAID",
        de: "Virtuelles RAID",
        es: "RAID virtual",
        pt: "RAID virtual",
        fr: "RAID virtuel",
        ru: "Виртуальный RAID",
    }

    btn_unlock_bitlocker {
        en: "Unlock BitLocker",
        tr: "BitLocker kilidini aç",
        de: "BitLocker entsperren",
        es: "Desbloquear BitLocker",
        pt: "Desbloquear BitLocker",
        fr: "Déverrouiller BitLocker",
        ru: "Разблокировать BitLocker",
    }

    bitlocker_hint {
        en: "Read a BitLocker-encrypted volume or image with its password or 48-digit recovery key. The key stays in memory only.",
        tr: "BitLocker ile şifrelenmiş bir birimi ya da imajı parolası veya 48 haneli kurtarma anahtarıyla okur. Anahtar yalnızca bellekte kalır.",
        de: "Liest ein mit BitLocker verschlüsseltes Volume oder Abbild mit seinem Kennwort oder 48-stelligen Wiederherstellungsschlüssel. Der Schlüssel bleibt nur im Speicher.",
        es: "Lee un volumen o imagen cifrado con BitLocker con su contraseña o su clave de recuperación de 48 dígitos. La clave solo queda en memoria.",
        pt: "Lê um volume ou imagem criptografado com BitLocker com a senha ou a chave de recuperação de 48 dígitos. A chave fica só na memória.",
        fr: "Lit un volume ou une image chiffré par BitLocker avec son mot de passe ou sa clé de récupération à 48 chiffres. La clé reste uniquement en mémoire.",
        ru: "Читает том или образ, зашифрованный BitLocker, по паролю или 48-значному ключу восстановления. Ключ хранится только в памяти.",
    }

    bitlocker_secret_hint {
        en: "Password or recovery key",
        tr: "Parola veya kurtarma anahtarı",
        de: "Kennwort oder Wiederherstellungsschlüssel",
        es: "Contraseña o clave de recuperación",
        pt: "Senha ou chave de recuperação",
        fr: "Mot de passe ou clé de récupération",
        ru: "Пароль или ключ восстановления",
    }

    bitlocker_unlock {
        en: "Unlock",
        tr: "Kilidi aç",
        de: "Entsperren",
        es: "Desbloquear",
        pt: "Desbloquear",
        fr: "Déverrouiller",
        ru: "Разблокировать",
    }

    bitlocker_unlocking {
        en: "Unlocking…",
        tr: "Kilit açılıyor…",
        de: "Wird entsperrt…",
        es: "Desbloqueando…",
        pt: "Desbloqueando…",
        fr: "Déverrouillage…",
        ru: "Разблокировка…",
    }

    raid_hint {
        en: "Read the disks or images of a RAID or NAS as the one volume they make up. Read only.",
        tr: "Bir RAID'in ya da NAS'ın disklerini veya imajlarını oluşturdukları tek birim olarak okur. Salt okunur.",
        de: "Liest die Laufwerke oder Abbilder eines RAID oder NAS als das eine Volume, das sie bilden. Nur lesend.",
        es: "Lee los discos o imágenes de un RAID o NAS como el volumen único que forman. Solo lectura.",
        pt: "Lê os discos ou imagens de um RAID ou NAS como o volume único que formam. Somente leitura.",
        fr: "Lit les disques ou images d’un RAID ou NAS comme le volume unique qu’ils forment. Lecture seule.",
        ru: "Читает диски или образы RAID или NAS как один том, который они образуют. Только чтение.",
    }

    raid_members {
        en: "Disks, in order",
        tr: "Diskler, sırasıyla",
        de: "Laufwerke, in Reihenfolge",
        es: "Discos, en orden",
        pt: "Discos, em ordem",
        fr: "Disques, dans l’ordre",
        ru: "Диски по порядку",
    }

    raid_add_image {
        en: "Add image…",
        tr: "İmaj ekle…",
        de: "Abbild hinzufügen…",
        es: "Añadir imagen…",
        pt: "Adicionar imagem…",
        fr: "Ajouter une image…",
        ru: "Добавить образ…",
    }

    raid_add_drive {
        en: "Add drive",
        tr: "Sürücü ekle",
        de: "Laufwerk hinzufügen",
        es: "Añadir unidad",
        pt: "Adicionar unidade",
        fr: "Ajouter un lecteur",
        ru: "Добавить диск",
    }

    raid_add_missing {
        en: "Add missing disk",
        tr: "Eksik disk ekle",
        de: "Fehlendes Laufwerk hinzufügen",
        es: "Añadir disco que falta",
        pt: "Adicionar disco ausente",
        fr: "Ajouter un disque manquant",
        ru: "Добавить отсутствующий диск",
    }

    raid_missing {
        en: "missing",
        tr: "eksik",
        de: "fehlt",
        es: "falta",
        pt: "ausente",
        fr: "manquant",
        ru: "отсутствует",
    }

    raid_detect {
        en: "Read settings from the disks",
        tr: "Ayarları disklerden oku",
        de: "Einstellungen von den Laufwerken lesen",
        es: "Leer la configuración de los discos",
        pt: "Ler as configurações dos discos",
        fr: "Lire les réglages sur les disques",
        ru: "Прочитать настройки с дисков",
    }

    raid_detect_hint {
        en: "Linux software RAID (md), used by most NAS boxes, keeps the level, chunk size and disk order on every disk.",
        tr: "Çoğu NAS'ın kullandığı Linux yazılım RAID'i (md) seviyeyi, parça boyutunu ve disk sırasını her diskte saklar.",
        de: "Linux-Software-RAID (md), das die meisten NAS nutzen, speichert Level, Chunk-Größe und Reihenfolge auf jedem Laufwerk.",
        es: "El RAID por software de Linux (md), que usan la mayoría de los NAS, guarda el nivel, el tamaño de bloque y el orden en cada disco.",
        pt: "O RAID por software do Linux (md), usado pela maioria dos NAS, guarda o nível, o tamanho do bloco e a ordem em cada disco.",
        fr: "Le RAID logiciel Linux (md), utilisé par la plupart des NAS, garde le niveau, la taille de bloc et l’ordre sur chaque disque.",
        ru: "Программный RAID Linux (md), который используют большинство NAS, хранит уровень, размер блока и порядок на каждом диске.",
    }

    raid_level {
        en: "Level",
        tr: "Seviye",
        de: "Level",
        es: "Nivel",
        pt: "Nível",
        fr: "Niveau",
        ru: "Уровень",
    }

    raid_chunk {
        en: "Chunk size",
        tr: "Parça boyutu",
        de: "Chunk-Größe",
        es: "Tamaño de bloque",
        pt: "Tamanho do bloco",
        fr: "Taille de bloc",
        ru: "Размер блока",
    }

    raid_layout {
        en: "Parity layout",
        tr: "Eşlik düzeni",
        de: "Paritätslayout",
        es: "Disposición de paridad",
        pt: "Layout de paridade",
        fr: "Disposition de parité",
        ru: "Схема чётности",
    }

    raid_offset {
        en: "Data starts at",
        tr: "Veri başlangıcı",
        de: "Daten beginnen bei",
        es: "Los datos empiezan en",
        pt: "Os dados começam em",
        fr: "Les données commencent à",
        ru: "Данные начинаются с",
    }

    raid_create {
        en: "Add as source",
        tr: "Kaynak olarak ekle",
        de: "Als Quelle hinzufügen",
        es: "Añadir como origen",
        pt: "Adicionar como origem",
        fr: "Ajouter comme source",
        ru: "Добавить как источник",
    }

    raid_cancel {
        en: "Cancel",
        tr: "Vazgeç",
        de: "Abbrechen",
        es: "Cancelar",
        pt: "Cancelar",
        fr: "Annuler",
        ru: "Отмена",
    }

    btn_hex_viewer {
        en: "Disk viewer",
        tr: "Disk görüntüleyici",
        de: "Datenträgeransicht",
        es: "Visor de disco",
        pt: "Visualizador de disco",
        fr: "Visionneuse de disque",
        ru: "Просмотр диска",
    }

    hex_viewer_hint {
        en: "Look at the raw bytes of the chosen drive, sector by sector. Read only: nothing is written.",
        tr: "Seçili sürücünün ham baytlarına sektör sektör bakın. Salt okunur: hiçbir şey yazılmaz.",
        de: "Die Rohdaten des gewählten Laufwerks Sektor für Sektor ansehen. Nur lesend: nichts wird geschrieben.",
        es: "Vea los bytes en bruto de la unidad elegida, sector a sector. Solo lectura: no se escribe nada.",
        pt: "Veja os bytes brutos da unidade escolhida, setor a setor. Somente leitura: nada é gravado.",
        fr: "Voir les octets bruts du lecteur choisi, secteur par secteur. Lecture seule\u{a0}: rien n’est écrit.",
        ru: "Просмотр сырых байтов выбранного диска по секторам. Только чтение: ничего не записывается.",
    }

    hex_back {
        en: "Back",
        tr: "Geri",
        de: "Zurück",
        es: "Volver",
        pt: "Voltar",
        fr: "Retour",
        ru: "Назад",
    }

    hex_read_only {
        en: "Read only",
        tr: "Salt okunur",
        de: "Nur lesend",
        es: "Solo lectura",
        pt: "Somente leitura",
        fr: "Lecture seule",
        ru: "Только чтение",
    }

    hex_sector {
        en: "Sector",
        tr: "Sektör",
        de: "Sektor",
        es: "Sector",
        pt: "Setor",
        fr: "Secteur",
        ru: "Сектор",
    }

    hex_go_offset {
        en: "Go to byte",
        tr: "Bayta git",
        de: "Zu Byte",
        es: "Ir al byte",
        pt: "Ir ao byte",
        fr: "Aller à l’octet",
        ru: "К байту",
    }

    hex_go_sector {
        en: "Go to sector",
        tr: "Sektöre git",
        de: "Zu Sektor",
        es: "Ir al sector",
        pt: "Ir ao setor",
        fr: "Aller au secteur",
        ru: "К сектору",
    }

    hex_goto_hint {
        en: "A number such as 4096, 0x1000 or 1000h.",
        tr: "4096, 0x1000 veya 1000h gibi bir sayı.",
        de: "Eine Zahl wie 4096, 0x1000 oder 1000h.",
        es: "Un número como 4096, 0x1000 o 1000h.",
        pt: "Um número como 4096, 0x1000 ou 1000h.",
        fr: "Un nombre comme 4096, 0x1000 ou 1000h.",
        ru: "Число, например 4096, 0x1000 или 1000h.",
    }

    hex_bad_number {
        en: "That is not a number on this drive.",
        tr: "Bu, sürücüde geçerli bir sayı değil.",
        de: "Das ist keine Zahl auf diesem Laufwerk.",
        es: "Ese número no está en esta unidad.",
        pt: "Esse número não existe nesta unidade.",
        fr: "Ce nombre n’existe pas sur ce lecteur.",
        ru: "Такого числа на этом диске нет.",
    }

    hex_find {
        en: "Find",
        tr: "Bul",
        de: "Suchen",
        es: "Buscar",
        pt: "Procurar",
        fr: "Chercher",
        ru: "Найти",
    }

    hex_find_hint {
        en: "Text, or hex bytes with spaces between them (FF D8 FF). Searches forwards from the next byte.",
        tr: "Metin ya da aralarında boşluk olan hex baytlar (FF D8 FF). Sonraki bayttan ileriye doğru arar.",
        de: "Text oder Hex-Bytes mit Leerzeichen dazwischen (FF D8 FF). Sucht ab dem nächsten Byte vorwärts.",
        es: "Texto, o bytes hex separados por espacios (FF D8 FF). Busca hacia delante desde el byte siguiente.",
        pt: "Texto, ou bytes hex separados por espaços (FF D8 FF). Procura para a frente a partir do próximo byte.",
        fr: "Du texte, ou des octets hex séparés par des espaces (FF D8 FF). Cherche vers l’avant à partir de l’octet suivant.",
        ru: "Текст или hex-байты через пробел (FF D8 FF). Поиск вперёд со следующего байта.",
    }

    hex_next_data {
        en: "Next data",
        tr: "Sonraki veri",
        de: "Nächste Daten",
        es: "Siguientes datos",
        pt: "Próximos dados",
        fr: "Données suivantes",
        ru: "Следующие данные",
    }

    hex_next_data_hint {
        en: "Skips to the next sector that is not all zeros.",
        tr: "Tamamı sıfır olmayan sonraki sektöre atlar.",
        de: "Springt zum nächsten Sektor, der nicht nur Nullen enthält.",
        es: "Salta al siguiente sector que no sea todo ceros.",
        pt: "Pula para o próximo setor que não seja só zeros.",
        fr: "Passe au prochain secteur qui n’est pas entièrement à zéro.",
        ru: "Переходит к следующему сектору, где не одни нули.",
    }

    hex_searching {
        en: "Searching",
        tr: "Aranıyor",
        de: "Suche läuft",
        es: "Buscando",
        pt: "Procurando",
        fr: "Recherche",
        ru: "Поиск",
    }

    hex_not_found {
        en: "Not found before the end of the drive.",
        tr: "Sürücünün sonuna kadar bulunamadı.",
        de: "Bis zum Ende des Laufwerks nicht gefunden.",
        es: "No se encontró hasta el final de la unidad.",
        pt: "Não encontrado até o fim da unidade.",
        fr: "Introuvable jusqu’à la fin du lecteur.",
        ru: "Не найдено до конца диска.",
    }

    hex_read_error {
        en: "This sector could not be read.",
        tr: "Bu sektör okunamadı.",
        de: "Dieser Sektor konnte nicht gelesen werden.",
        es: "No se pudo leer este sector.",
        pt: "Não foi possível ler este setor.",
        fr: "Ce secteur n’a pas pu être lu.",
        ru: "Этот сектор не удалось прочитать.",
    }

    hex_structure {
        en: "What this sector holds",
        tr: "Bu sektörde ne var",
        de: "Was dieser Sektor enthält",
        es: "Qué contiene este sector",
        pt: "O que este setor contém",
        fr: "Ce que contient ce secteur",
        ru: "Что в этом секторе",
    }

    hex_no_structure {
        en: "No known structure: file contents, free space or unknown data.",
        tr: "Bilinen bir yapı yok: dosya içeriği, boş alan ya da bilinmeyen veri.",
        de: "Keine bekannte Struktur: Dateiinhalt, freier Speicher oder unbekannte Daten.",
        es: "Ninguna estructura conocida: contenido de archivo, espacio libre o datos desconocidos.",
        pt: "Nenhuma estrutura conhecida: conteúdo de arquivo, espaço livre ou dados desconhecidos.",
        fr: "Aucune structure connue\u{a0}: contenu de fichier, espace libre ou données inconnues.",
        ru: "Известной структуры нет: содержимое файла, свободное место или неизвестные данные.",
    }

    hex_values {
        en: "Selected byte",
        tr: "Seçili bayt",
        de: "Gewähltes Byte",
        es: "Byte seleccionado",
        pt: "Byte selecionado",
        fr: "Octet sélectionné",
        ru: "Выбранный байт",
    }

    hex_partitions {
        en: "Partitions",
        tr: "Bölümler",
        de: "Partitionen",
        es: "Particiones",
        pt: "Partições",
        fr: "Partitions",
        ru: "Разделы",
    }

    hex_show_on_disk {
        en: "Show on disk",
        tr: "Diskte göster",
        de: "Auf dem Datenträger zeigen",
        es: "Mostrar en el disco",
        pt: "Mostrar no disco",
        fr: "Afficher sur le disque",
        ru: "Показать на диске",
    }

    opt_old_records {
        en: "Find files from before a format (slow)",
        tr: "Biçimlendirme öncesi dosyaları da bul (yavaş)",
        de: "Dateien von vor einer Formatierung suchen (langsam)",
        es: "Buscar archivos anteriores a un formateo (lento)",
        pt: "Procurar arquivos de antes de uma formatação (lento)",
        fr: "Chercher les fichiers d’avant un formatage (lent)",
        ru: "Искать файлы, бывшие до форматирования (медленно)",
    }

    opt_old_records_hint {
        en: "NTFS, FAT32 and exFAT: reads the whole drive for old file records and folders, which keep names. APFS: finds deleted files in old tree nodes. ReFS: searches the whole drive for deleted files.",
        tr: "NTFS, FAT32 ve exFAT: eski dosya kayıtları ve klasörler için tüm sürücüyü okur; bunlarda adlar durur. APFS: silinen dosyaları eski ağaç düğümlerinde bulur. ReFS: silinen dosyaları tüm sürücüde arar.",
        de: "NTFS, FAT32 und exFAT: liest das ganze Laufwerk nach alten Dateieinträgen und Ordnern, die Namen behalten. APFS: findet gelöschte Dateien in alten Baumknoten. ReFS: sucht gelöschte Dateien auf dem ganzen Laufwerk.",
        es: "NTFS, FAT32 y exFAT: lee toda la unidad en busca de registros y carpetas antiguos, que conservan los nombres. APFS: encuentra archivos eliminados en nodos antiguos del árbol. ReFS: busca archivos eliminados en toda la unidad.",
        pt: "NTFS, FAT32 e exFAT: lê a unidade inteira em busca de registros e pastas antigos, que guardam os nomes. APFS: encontra arquivos excluídos em nós antigos da árvore. ReFS: procura arquivos excluídos na unidade inteira.",
        fr: "NTFS, FAT32 et exFAT\u{a0}: lit tout le lecteur à la recherche d’anciens enregistrements et dossiers, qui gardent les noms. APFS\u{a0}: retrouve les fichiers supprimés dans d’anciens nœuds de l’arbre. ReFS\u{a0}: cherche les fichiers supprimés sur tout le lecteur.",
        ru: "NTFS, FAT32 и exFAT: читает весь диск в поисках старых записей о файлах и папок; в них остаются имена. APFS: находит удалённые файлы в старых узлах дерева. ReFS: ищет удалённые файлы по всему диску.",
    }

    empty_next_old_records {
        en: "If the drive was formatted, tick 'Find files from before a format' and scan again.",
        tr: "Sürücü biçimlendirildiyse 'Biçimlendirme öncesi dosyaları da bul' seçeneğini işaretleyip yeniden tarayın.",
        de: "Wurde das Laufwerk formatiert, aktivieren Sie „Dateien von vor einer Formatierung suchen“ und scannen Sie erneut.",
        es: "Si la unidad se formateó, marque «Buscar archivos anteriores a un formateo» y analice de nuevo.",
        pt: "Se a unidade foi formatada, marque “Procurar arquivos de antes de uma formatação” e verifique de novo.",
        fr: "Si le lecteur a été formaté, cochez «\u{a0}Chercher les fichiers d’avant un formatage\u{a0}» et relancez l’analyse.",
        ru: "Если диск форматировали, отметьте «Искать файлы, бывшие до форматирования» и сканируйте снова.",
    }
}

impl Lang {
    pub fn image_open_failed(self, why: &str) -> String {
        tf!(self, (why);
            en: "Could not open the disk image: {0}",
            tr: "Disk imajı açılamadı: {0}",
            de: "Das Abbild konnte nicht geöffnet werden: {0}",
            es: "No se pudo abrir la imagen de disco: {0}",
            pt: "Não foi possível abrir a imagem de disco: {0}",
            fr: "Impossible d’ouvrir l’image disque\u{a0}: {0}",
            ru: "Не удалось открыть образ диска: {0}",
        )
    }

    /// "About 12 min left", for an estimate in seconds.
    pub fn time_left(self, seconds: u64) -> String {
        let minutes = seconds.div_ceil(60);
        if seconds < 60 {
            return self.time_left_under_minute().to_string();
        }
        if minutes < 60 {
            return tf!(self, (minutes);
                en: "About {0} min left",
                tr: "Yaklaşık {0} dk kaldı",
                de: "Noch etwa {0} Min.",
                es: "Quedan unos {0} min",
                pt: "Faltam cerca de {0} min",
                fr: "Environ {0} min restantes",
                ru: "Осталось около {0} мин",
            );
        }
        tf!(self, (minutes / 60, minutes % 60);
            en: "About {0} h {1} min left",
            tr: "Yaklaşık {0} sa {1} dk kaldı",
            de: "Noch etwa {0} Std. {1} Min.",
            es: "Quedan unas {0} h {1} min",
            pt: "Faltam cerca de {0} h {1} min",
            fr: "Environ {0} h {1} min restantes",
            ru: "Осталось около {0} ч {1} мин",
        )
    }

    pub fn volume_blocked_body(self, drive: &str) -> String {
        tf!(self, (drive);
            en: "Windows won't let {0} be read raw. This happens on drives encrypted with BitLocker.\n\nOpenRecover can take a temporary shadow copy (snapshot) of the drive and scan that instead. It has everything, deleted files included. It takes a few seconds, uses almost no space and is deleted when the program closes.",
            tr: "Windows {0} sürücüsünün ham okunmasına izin vermiyor. Bu, BitLocker ile şifrelenmiş sürücülerde olur.\n\nOpenRecover sürücünün geçici bir gölge kopyasını (anlık görüntüsünü) alıp onu tarayabilir. Silinmiş dosyalar dahil her şey onda bulunur. Birkaç saniyede oluşur, neredeyse yer kaplamaz ve program kapanınca silinir.",
            de: "Windows erlaubt kein Rohlesen von {0}. Das passiert bei Laufwerken, die mit BitLocker verschlüsselt sind.\n\nOpenRecover kann stattdessen eine temporäre Schattenkopie (Momentaufnahme) des Laufwerks erstellen und diese scannen. Sie enthält alles, auch gelöschte Dateien. Das dauert nur wenige Sekunden, belegt fast keinen Speicherplatz und wird beim Beenden des Programms gelöscht.",
            es: "Windows no permite leer {0} en bruto. Esto ocurre en las unidades cifradas con BitLocker.\n\nOpenRecover puede crear una instantánea temporal (copia de sombra) de la unidad y analizarla en su lugar. Contiene todo, incluidos los archivos eliminados. Tarda unos segundos, apenas ocupa espacio y se elimina al cerrar el programa.",
            pt: "O Windows não permite a leitura bruta de {0}. Isso acontece em unidades criptografadas com BitLocker.\n\nO OpenRecover pode criar uma cópia de sombra (instantâneo) temporária da unidade e verificá-la no lugar. Ela contém tudo, inclusive os arquivos excluídos. Leva alguns segundos, quase não ocupa espaço e é excluída quando o programa é fechado.",
            fr: "Windows n'autorise pas la lecture brute de {0}. Cela arrive avec les lecteurs chiffrés par BitLocker.\n\nOpenRecover peut créer un cliché instantané temporaire du lecteur et l'analyser à la place. Il contient tout, fichiers supprimés compris. Cela prend quelques secondes, n'occupe presque aucune place et le cliché est supprimé à la fermeture du programme.",
            ru: "Windows не позволяет читать {0} напрямую. Так бывает с дисками, зашифрованными BitLocker.\n\nOpenRecover может создать временную теневую копию (снимок) диска и просканировать её. В ней есть всё, включая удалённые файлы. Это занимает несколько секунд, почти не требует места и удаляется при закрытии программы.",
        )
    }

    pub fn volume_blocked_failed(self, drive: &str, why: &str) -> String {
        tf!(self, (drive, why);
            en: "{0} couldn't be scanned: Windows won't read this drive raw (it is most likely encrypted with BitLocker) and a temporary snapshot couldn't be used ({1}). You can scan an existing shadow copy (Previous Versions) instead.",
            tr: "{0} taranamadı: Windows bu sürücünün (büyük ihtimalle BitLocker ile şifreli) ham okunmasına izin vermiyor ve geçici gölge kopya kullanılamadı ({1}). Bunun yerine var olan bir gölge kopyayı (Önceki Sürümler) tarayabilirsiniz.",
            de: "{0} konnte nicht gescannt werden: Windows erlaubt kein Rohlesen dieses Laufwerks (wahrscheinlich ist es mit BitLocker verschlüsselt) und eine temporäre Schattenkopie konnte nicht verwendet werden ({1}). Stattdessen können Sie eine vorhandene Schattenkopie (Vorherige Versionen) scannen.",
            es: "No se pudo analizar {0}: Windows no permite leer esta unidad en bruto (lo más probable es que esté cifrada con BitLocker) y no se pudo usar una instantánea temporal ({1}). En su lugar, puedes analizar una instantánea existente (Versiones anteriores).",
            pt: "Não foi possível verificar {0}: o Windows não permite a leitura bruta desta unidade (provavelmente ela está criptografada com BitLocker) e não foi possível usar uma cópia de sombra temporária ({1}). Você pode verificar uma cópia de sombra existente (Versões anteriores).",
            fr: "Impossible d'analyser {0}\u{a0}: Windows n'autorise pas la lecture brute de ce lecteur (il est très probablement chiffré par BitLocker) et un cliché temporaire n'a pas pu être utilisé ({1}). Vous pouvez analyser à la place un cliché existant (Versions précédentes).",
            ru: "Не удалось просканировать {0}: Windows не позволяет читать этот диск напрямую (скорее всего, он зашифрован BitLocker), а временный снимок использовать не удалось ({1}). Вместо этого можно просканировать существующую теневую копию (Предыдущие версии).",
        )
    }

    pub fn resume_body(self, name: &str, percent: u32, found: usize, saved: &str) -> String {
        let files = self.count(found as u64, Noun::File);
        t!(self;
            en: format!(
                "A scan of {} stopped at {}% ({} files found so far, saved {}).\n\nContinue where it left off, or start over?",
                name, percent, found, saved
            ),
            tr: format!(
                "{} için yapılan bir tarama %{} noktasında yarım kalmış ({} dosya bulundu, kayıt: {}).\n\nKaldığı yerden devam edebilir ya da baştan başlayabilirsiniz.",
                name, percent, found, saved
            ),
            de: format!(
                "Ein Scan von {} wurde bei {}\u{a0}% unterbrochen (bisher {} gefunden, gespeichert: {}).\n\nMöchten Sie dort fortfahren, wo er aufgehört hat, oder neu beginnen?",
                name, percent, files, saved
            ),
            es: format!(
                "Un análisis de {} se detuvo al {}\u{a0}% (hasta ahora, {} encontrados; guardado: {}).\n\n¿Quieres continuar donde se quedó o empezar de nuevo?",
                name, percent, files, saved
            ),
            pt: format!(
                "Uma varredura de {} parou em {}% (até agora, {} encontrados; salva em: {}).\n\nContinuar de onde parou ou recomeçar?",
                name, percent, files, saved
            ),
            fr: format!(
                "Une analyse de {} s'est arrêtée à {}\u{a0}% ({} trouvés jusqu'ici, sauvegarde\u{a0}: {}).\n\nReprendre là où elle s'est arrêtée ou recommencer\u{a0}?",
                name, percent, files, saved
            ),
            ru: format!(
                "Сканирование {} остановилось на {}\u{a0}% (пока найдено: {}, сохранено: {}).\n\nПродолжить с места остановки или начать заново?",
                name, percent, files, saved
            ),
        )
    }

    pub fn resume_continue(self, percent: u32, found: usize) -> String {
        let files = self.count(found as u64, Noun::File);
        t!(self;
            en: format!(
                "Continue the previous scan ({}% done, {} files found)",
                percent, found
            ),
            tr: format!("Önceki taramaya devam et (%{}, {} dosya)", percent, found),
            de: format!("Vorherigen Scan fortsetzen ({}\u{a0}% fertig, {} gefunden)", percent, files),
            es: format!("Continuar el análisis anterior ({}\u{a0}% completado, {} encontrados)", percent, files),
            pt: format!("Continuar a varredura anterior ({}% concluída, {} encontrados)", percent, files),
            fr: format!("Reprendre l'analyse précédente ({}\u{a0}% effectué, {} trouvés)", percent, files),
            ru: format!("Продолжить предыдущее сканирование ({}\u{a0}% выполнено, найдено: {})", percent, files),
        )
    }

    pub fn resume_home_notice(self, name: &str, percent: u32) -> String {
        tf!(self, (name, percent);
            en: "An unfinished scan of {0} ({1}% done) can be continued: select that source and start the scan again with the same settings.",
            tr: "Yarım kalmış bir tarama var: {0} (%{1}). Bu kaynağı seçip aynı ayarlarla taramayı başlatınca kaldığı yerden devam edebilirsiniz.",
            de: "Ein unvollständiger Scan von {0} ({1}\u{a0}% fertig) kann fortgesetzt werden: Wählen Sie diese Quelle und starten Sie den Scan mit denselben Einstellungen erneut.",
            es: "Se puede continuar un análisis sin terminar de {0} ({1}\u{a0}% completado): selecciona ese origen y vuelve a iniciar el análisis con los mismos ajustes.",
            pt: "Uma varredura incompleta de {0} ({1}% concluída) pode ser continuada: selecione essa origem e inicie a varredura de novo com as mesmas configurações.",
            fr: "Une analyse inachevée de {0} ({1}\u{a0}% effectué) peut être reprise\u{a0}: sélectionnez cette source et relancez l'analyse avec les mêmes réglages.",
            ru: "Незавершённое сканирование {0} (выполнено {1}\u{a0}%) можно продолжить: выберите этот источник и снова запустите сканирование с теми же настройками.",
        )
    }

    pub fn img_pass_label(self, pass: u8, round: u32, rounds: u32) -> String {
        match pass {
            1 => t!(self;
                en: "Pass 1/3: copying".to_string(),
                tr: "Tur 1/3: kopyalama".to_string(),
                de: "Durchgang 1/3: Kopieren".to_string(),
                es: "Pasada 1/3: copiando".to_string(),
                pt: "Passagem 1/3: copiando".to_string(),
                fr: "Passe 1/3\u{a0}: copie".to_string(),
                ru: "Проход 1/3: копирование".to_string(),
            ),
            2 => t!(self;
                en: "Pass 2/3: skipped areas".to_string(),
                tr: "Tur 2/3: atlanan alanlar".to_string(),
                de: "Durchgang 2/3: übersprungene Bereiche".to_string(),
                es: "Pasada 2/3: zonas omitidas".to_string(),
                pt: "Passagem 2/3: áreas puladas".to_string(),
                fr: "Passe 2/3\u{a0}: zones ignorées".to_string(),
                ru: "Проход 2/3: пропущенные участки".to_string(),
            ),
            _ => tf!(self, (round, rounds);
                en: "Pass 3/3: retrying bad sectors ({0}/{1})",
                tr: "Tur 3/3: bozuk sektörleri yeniden dene ({0}/{1})",
                de: "Durchgang 3/3: fehlerhafte Sektoren erneut versuchen ({0}/{1})",
                es: "Pasada 3/3: reintentando sectores dañados ({0}/{1})",
                pt: "Passagem 3/3: tentando de novo os setores ruins ({0}/{1})",
                fr: "Passe 3/3\u{a0}: nouvelle tentative sur les secteurs défectueux ({0}/{1})",
                ru: "Проход 3/3: повтор для сбойных секторов ({0}/{1})",
            ),
        }
    }

    /// Imaging progress line; the sizes are already formatted.
    pub fn img_detail(self, pass: &str, good: &str, left: &str, speed: &str) -> String {
        tf!(self, (pass, good, left, speed);
            en: "{0} · {1} read · {2} left · {3}/s",
            tr: "{0} · {1} okundu · {2} kaldı · {3}/sn",
            de: "{0} · {1} gelesen · {2} übrig · {3}/s",
            es: "{0} · {1} leídos · {2} restantes · {3}/s",
            pt: "{0} · {1} lidos · {2} restantes · {3}/s",
            fr: "{0} · {1} lus · {2} restants · {3}/s",
            ru: "{0} · прочитано {1} · осталось {2} · {3}/с",
        )
    }

    pub fn img_bad_pill(self, bad: &str) -> String {
        tf!(self, (bad);
            en: "Unreadable: {0}",
            tr: "Okunamayan: {0}",
            de: "Nicht lesbar: {0}",
            es: "Ilegible: {0}",
            pt: "Ilegível: {0}",
            fr: "Illisible\u{a0}: {0}",
            ru: "Не читается: {0}",
        )
    }

    pub fn img_resume_notice(self, good: &str) -> String {
        tf!(self, (good);
            en: "Continuing an earlier imaging run ({0} already read).",
            tr: "Önceki imaj alma sürüyor ({0} zaten okunmuş).",
            de: "Ein früherer Imaging-Lauf wird fortgesetzt ({0} bereits gelesen).",
            es: "Se continúa una creación de imagen anterior ({0} ya leídos).",
            pt: "Continuando uma criação de imagem anterior ({0} já lidos).",
            fr: "Reprise d'une création d'image précédente ({0} déjà lus).",
            ru: "Продолжается прерванное создание образа (уже прочитано {0}).",
        )
    }

    pub fn img_exists_no_map(self, path: &str) -> String {
        tf!(self, (path);
            en: "{0} already exists without a .map file and will not be overwritten. Pick another name.",
            tr: "{0} zaten var ve yanında .map dosyası yok; üzerine yazılmaz. Başka bir ad seçin.",
            de: "{0} existiert bereits ohne .map-Datei und wird nicht überschrieben. Wählen Sie einen anderen Namen.",
            es: "{0} ya existe sin archivo .map y no se sobrescribirá. Elige otro nombre.",
            pt: "{0} já existe sem um arquivo .map e não será sobrescrito. Escolha outro nome.",
            fr: "{0} existe déjà sans fichier .map et ne sera pas écrasé. Choisissez un autre nom.",
            ru: "{0} уже существует без файла .map и не будет перезаписан. Выберите другое имя.",
        )
    }

    /// First part of the final imaging notice (sizes already formatted).
    pub(crate) fn img_summary_head(
        self,
        complete: bool,
        out: &str,
        read: &str,
        total: &str,
    ) -> String {
        if complete {
            tf!(self, (out, read, total);
                en: "Image ready: {0}. {1} of {2} read",
                tr: "İmaj hazır: {0}. {1} / {2} okundu",
                de: "Image fertig: {0}. {1} von {2} gelesen",
                es: "Imagen lista: {0}. {1} de {2} leídos",
                pt: "Imagem pronta: {0}. {1} de {2} lidos",
                fr: "Image prête\u{a0}: {0}. {1} lus sur {2}",
                ru: "Образ готов: {0}. Прочитано {1} из {2}",
            )
        } else {
            tf!(self, (out, read, total);
                en: "Imaging stopped (partial image): {0}. {1} of {2} read",
                tr: "İmaj alma durdu (eksik imaj): {0}. {1} / {2} okundu",
                de: "Imaging abgebrochen (unvollständiges Image): {0}. {1} von {2} gelesen",
                es: "Creación de imagen detenida (imagen parcial): {0}. {1} de {2} leídos",
                pt: "Criação de imagem interrompida (imagem parcial): {0}. {1} de {2} lidos",
                fr: "Création d'image interrompue (image partielle)\u{a0}: {0}. {1} lus sur {2}",
                ru: "Создание образа остановлено (неполный образ): {0}. Прочитано {1} из {2}",
            )
        }
    }

    pub(crate) fn img_summary_bad(self, bad: &str) -> String {
        tf!(self, (bad);
            en: ", {0} unreadable (zeros in the image)",
            tr: ", {0} okunamadı (imajda sıfır)",
            de: ", {0} nicht lesbar (im Image mit Nullen gefüllt)",
            es: ", {0} ilegibles (ceros en la imagen)",
            pt: ", {0} ilegíveis (zeros na imagem)",
            fr: ", {0} illisibles (des zéros dans l'image)",
            ru: ", не удалось прочитать {0} (в образе нули)",
        )
    }

    pub(crate) fn img_summary_left(self, left: &str) -> String {
        tf!(self, (left);
            en: ", {0} not read yet; pick the same image to continue",
            tr: ", {0} henüz okunmadı; devam etmek için aynı imajı seçin",
            de: ", {0} noch nicht gelesen; wählen Sie dasselbe Image, um fortzufahren",
            es: ", {0} sin leer todavía; elige la misma imagen para continuar",
            pt: ", {0} ainda não lidos; escolha a mesma imagem para continuar",
            fr: ", {0} pas encore lus\u{a0}; sélectionnez la même image pour reprendre",
            ru: ", ещё не прочитано {0}; чтобы продолжить, выберите тот же образ",
        )
    }

    pub(crate) fn img_summary_slow(self, events: u32) -> String {
        t!(self;
            en: format!(", {} slow reads", events),
            tr: format!(", {} yavaş okuma", events),
            de: format!(", {}", self.count(u64::from(events), Noun::SlowRead)),
            es: format!(", {}", self.count(u64::from(events), Noun::SlowRead)),
            pt: format!(", {}", self.count(u64::from(events), Noun::SlowRead)),
            fr: format!(", {}", self.count(u64::from(events), Noun::SlowRead)),
            ru: format!(", {}", self.count(u64::from(events), Noun::SlowRead)),
        )
    }

    pub(crate) fn img_summary_map(self, map: &str) -> String {
        tf!(self, (map);
            en: ". Map: {0}.",
            tr: ". Harita: {0}.",
            de: ". Map-Datei: {0}.",
            es: ". Mapa: {0}.",
            pt: ". Mapa: {0}.",
            fr: ". Fichier .map\u{a0}: {0}.",
            ru: ". Карта: {0}.",
        )
    }

    pub(crate) fn img_summary_ready(self) -> &'static str {
        t!(self;
            en: " It was added to the sources and selected; scan it now.",
            tr: " Kaynak listesine eklendi ve seçildi; şimdi taratabilirsiniz.",
            de: " Es wurde zu den Quellen hinzugefügt und ausgewählt; Sie können es jetzt scannen.",
            es: " Se añadió a las fuentes y quedó seleccionada; ya puedes analizarla.",
            pt: " Ela foi adicionada às fontes e selecionada; já dá para verificá-la.",
            fr: " Elle a été ajoutée aux sources et sélectionnée\u{a0}; vous pouvez l'analyser maintenant.",
            ru: " Образ добавлен в источники и выбран; теперь его можно сканировать.",
        )
    }

    /// Final notice after imaging; the sizes are formatted here.
    pub fn img_summary(self, s: &ImageSummary, out: &str) -> String {
        let mut t = self.img_summary_head(
            s.complete(),
            out,
            &format_bytes(s.good_bytes),
            &format_bytes(s.total_bytes),
        );
        t.push_str(&self.img_summary_bad(&format_bytes(s.bad_bytes)));
        if !s.complete() {
            t.push_str(&self.img_summary_left(&format_bytes(s.remaining_bytes)));
        }
        if s.slow_events > 0 {
            t.push_str(&self.img_summary_slow(s.slow_events));
        }
        t.push_str(&self.img_summary_map(&s.map_path.display().to_string()));
        if s.complete() {
            t.push_str(self.img_summary_ready());
        }
        t
    }

    /// "Found: N files" pill of the scan progress screen.
    pub fn found_files_pill(self, n: usize) -> String {
        t!(self;
            en: format!("Found: {} files", n),
            tr: format!("Bulunan: {} dosya", n),
            de: format!("Gefunden: {}", self.count(n as u64, Noun::File)),
            es: format!("Encontrados: {}", self.count(n as u64, Noun::File)),
            pt: format!("Encontrados: {}", self.count(n as u64, Noun::File)),
            fr: format!("Trouvés\u{a0}: {}", self.count(n as u64, Noun::File)),
            ru: format!("Найдено файлов: {}", n),
        )
    }

    /// "Found: N partitions" pill of the partition search screen.
    pub fn found_partitions_pill(self, n: usize) -> String {
        t!(self;
            en: format!("Found: {} partitions", n),
            tr: format!("Bulunan: {} bölüm", n),
            de: format!("Gefunden: {}", self.count(n as u64, Noun::Partition)),
            es: format!("Encontradas: {}", self.count(n as u64, Noun::Partition)),
            pt: format!("Encontradas: {}", self.count(n as u64, Noun::Partition)),
            fr: format!("Trouvées\u{a0}: {}", self.count(n as u64, Noun::Partition)),
            ru: format!("Найдено разделов: {}", n),
        )
    }

    pub fn partitions_found_notice(self, n: usize) -> String {
        t!(self;
            en: format!("Found {} partition(s) and added them to the sources. The first one is selected; scan it now.", n),
            tr: format!("{} bölüm bulundu ve kaynak listesine eklendi. İlki seçildi; şimdi taratabilirsiniz.", n),
            de: format!("{} gefunden und zu den Quellen hinzugefügt. Die erste ist ausgewählt; Sie können sie jetzt scannen.", self.count(n as u64, Noun::Partition)),
            es: format!("Se han añadido a las fuentes: {}. Se seleccionó la primera; ya puedes analizarla.", self.count(n as u64, Noun::Partition)),
            pt: format!("Adicionadas às fontes: {}. A primeira foi selecionada; já dá para verificá-la.", self.count(n as u64, Noun::Partition)),
            fr: format!("Ajoutées aux sources\u{a0}: {}. La première est sélectionnée\u{a0}; vous pouvez l'analyser maintenant.", self.count(n as u64, Noun::Partition)),
            ru: format!("Найдено разделов и добавлено в источники: {}. Первый выбран; теперь его можно сканировать.", n),
        )
    }

    /// `sectors_file` is the file name of the saved sector dump next to the report.
    pub fn partition_table_saved(
        self,
        table: &str,
        partitions: usize,
        report: &str,
        sectors_file: &str,
    ) -> String {
        let parts = self.count(partitions as u64, Noun::Partition);
        t!(self;
            en: format!("Partition table saved ({}, {} partitions): {}  +  {}", table, partitions, report, sectors_file),
            tr: format!("Bölüm tablosu kaydedildi ({}, {} bölüm): {}  +  {}", table, partitions, report, sectors_file),
            de: format!("Partitionstabelle gespeichert ({}, {}): {}  +  {}", table, parts, report, sectors_file),
            es: format!("Tabla de particiones guardada ({}, {}): {}  +  {}", table, parts, report, sectors_file),
            pt: format!("Tabela de partições salva ({}, {}): {}  +  {}", table, parts, report, sectors_file),
            fr: format!("Table de partitions enregistrée ({}, {})\u{a0}: {}  +  {}", table, parts, report, sectors_file),
            ru: format!("Таблица разделов сохранена ({}, {}): {}  +  {}", table, parts, report, sectors_file),
        )
    }

    pub fn partition_table_failed(self, err: &str) -> String {
        tf!(self, (err);
            en: "Could not save the partition table: {0}",
            tr: "Bölüm tablosu kaydedilemedi: {0}",
            de: "Die Partitionstabelle konnte nicht gespeichert werden: {0}",
            es: "No se pudo guardar la tabla de particiones: {0}",
            pt: "Não foi possível salvar a tabela de partições: {0}",
            fr: "Impossible d'enregistrer la table de partitions\u{a0}: {0}",
            ru: "Не удалось сохранить таблицу разделов: {0}",
        )
    }

    pub fn scan_saved(self, path: &str) -> String {
        tf!(self, (path);
            en: "Scan saved: {0}",
            tr: "Tarama kaydedildi: {0}",
            de: "Scan gespeichert: {0}",
            es: "Análisis guardado: {0}",
            pt: "Varredura salva: {0}",
            fr: "Analyse enregistrée\u{a0}: {0}",
            ru: "Сканирование сохранено: {0}",
        )
    }

    pub fn scan_save_failed(self, err: &str) -> String {
        tf!(self, (err);
            en: "Could not save the scan: {0}",
            tr: "Tarama kaydedilemedi: {0}",
            de: "Der Scan konnte nicht gespeichert werden: {0}",
            es: "No se pudo guardar el análisis: {0}",
            pt: "Não foi possível salvar a varredura: {0}",
            fr: "Impossible d'enregistrer l'analyse\u{a0}: {0}",
            ru: "Не удалось сохранить сканирование: {0}",
        )
    }

    pub fn scan_opened(self, path: &str) -> String {
        tf!(self, (path);
            en: "Scan opened: {0}",
            tr: "Tarama açıldı: {0}",
            de: "Scan geöffnet: {0}",
            es: "Análisis abierto: {0}",
            pt: "Varredura aberta: {0}",
            fr: "Analyse ouverte\u{a0}: {0}",
            ru: "Сканирование открыто: {0}",
        )
    }

    pub fn scan_open_failed(self, err: &str) -> String {
        tf!(self, (err);
            en: "Could not open the scan file: {0}",
            tr: "Tarama dosyası açılamadı: {0}",
            de: "Die Scan-Datei konnte nicht geöffnet werden: {0}",
            es: "No se pudo abrir el archivo de análisis: {0}",
            pt: "Não foi possível abrir o arquivo de varredura: {0}",
            fr: "Impossible d'ouvrir le fichier d'analyse\u{a0}: {0}",
            ru: "Не удалось открыть файл сканирования: {0}",
        )
    }

    pub fn source_unavailable(self, name: &str) -> String {
        tf!(self, (name);
            en: "The source cannot be opened right now ({0}). Connect the disk / image to preview and recover.",
            tr: "Kaynak şu an açılamıyor ({0}). Önizleme ve kurtarma için diski / imajı bağlayın.",
            de: "Die Quelle kann derzeit nicht geöffnet werden ({0}). Verbinden Sie den Datenträger bzw. das Image, um Vorschau und Wiederherstellung zu nutzen.",
            es: "No se puede abrir el origen en este momento ({0}). Conecta el disco o la imagen para previsualizar y recuperar.",
            pt: "A origem não pode ser aberta agora ({0}). Conecte o disco ou a imagem para pré-visualizar e recuperar.",
            fr: "La source est inaccessible pour le moment ({0}). Connectez le disque ou l'image pour prévisualiser et récupérer.",
            ru: "Сейчас источник открыть не удаётся ({0}). Подключите диск или образ, чтобы использовать просмотр и восстановление.",
        )
    }

    pub fn folder_not_mounted(self, folder: &str) -> String {
        tf!(self, (folder);
            en: "{0} is not on a mounted drive. Pick the drive or image from the source list instead.",
            tr: "{0} bağlı bir sürücüde bulunamadı. Sürücüyü veya imajı kaynak listesinden seçin.",
            de: "{0} befindet sich nicht auf einem eingebundenen Laufwerk. Wählen Sie stattdessen das Laufwerk oder Image aus der Quellenliste.",
            es: "{0} no está en una unidad montada. Elige en su lugar la unidad o la imagen de la lista de fuentes.",
            pt: "{0} não está em uma unidade montada. Escolha a unidade ou a imagem na lista de fontes.",
            fr: "{0} ne se trouve pas sur un lecteur monté. Choisissez plutôt le lecteur ou l'image dans la liste des sources.",
            ru: "{0} не находится на подключённом диске. Выберите диск или образ в списке источников.",
        )
    }

    /// Result line of a finished recovery (the checked part is added separately).
    pub fn recovered_summary(self, s: &RecoverSummary) -> String {
        let bytes = format_bytes(s.bytes_written);
        tf!(self, (
            s.recovered_intact,
            bytes,
            s.recovered_partial,
            s.recovered_zero_size,
            s.separated_trimmed,
            s.skipped_errors,
            s.elapsed_secs,
            s.recovered_overwritten
        );
            en: "Recovered: {0} intact ({1}) · {2} partial · {7} overwritten · {3} zero-byte · {4} TRIM separated · {5} errors ({6:.1}s)",
            tr: "Kurtarıldı: {0} sağlam ({1}) · {2} eksik · {7} üzerine yazılmış · {3} sıfır bayt · {4} TRIM ayrıldı · {5} hata ({6:.1} sn)",
            de: "Wiederhergestellt: {0} intakt ({1}) · {2} teilweise · {7} überschrieben · {3} Nullbyte · {4} TRIM getrennt · {5} Fehler ({6:.1} s)",
            es: "Recuperados: {0} intactos ({1}) · {2} parciales · {7} sobrescritos · {3} de cero bytes · {4} TRIM separados · {5} errores ({6:.1} s)",
            pt: "Recuperados: {0} íntegros ({1}) · {2} parciais · {7} sobrescritos · {3} com zero byte · {4} TRIM separados · {5} erros ({6:.1} s)",
            fr: "Récupérés\u{a0}: {0} intacts ({1}) · {2} partiels · {7} écrasés · {3} de zéro octet · {4} TRIM séparés · {5} erreurs ({6:.1} s)",
            ru: "Восстановлено: целых — {0} ({1}) · частично — {2} · перезаписано — {7} · нулевого размера — {3} · отделено TRIM — {4} · ошибок — {5} ({6:.1} с)",
        )
    }

    /// Verification part appended to the recovery result line.
    pub fn recovered_checked(self, ok: usize, bad: usize) -> String {
        tf!(self, (ok, bad);
            en: " · check: {0} OK, {1} corrupt",
            tr: " · doğrulama: {0} sağlam, {1} bozuk",
            de: " · Prüfung: {0} in Ordnung, {1} defekt",
            es: " · comprobación: {0} correctos, {1} dañados",
            pt: " · verificação: {0} ok, {1} corrompidos",
            fr: " · vérification\u{a0}: {0} valides, {1} corrompus",
            ru: " · проверка: целых — {0}, повреждённых — {1}",
        )
    }

    pub fn selected_files(self, n: usize, size: &str) -> String {
        t!(self;
            en: format!("Selected: {} files ({})", n, size),
            tr: format!("Seçili: {} dosya ({})", n, size),
            de: format!("Ausgewählt: {} ({})", self.count(n as u64, Noun::File), size),
            es: format!("Seleccionados: {} ({})", self.count(n as u64, Noun::File), size),
            pt: format!("Selecionados: {} ({})", self.count(n as u64, Noun::File), size),
            fr: format!("Sélectionnés\u{a0}: {} ({})", self.count(n as u64, Noun::File), size),
            ru: format!("Выбрано файлов: {} ({})", n, size),
        )
    }
}
