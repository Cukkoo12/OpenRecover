//! GUI text in seven languages (German, Spanish, Brazilian Portuguese,
//! French, Russian, Turkish, English). The CLI stays English-only.
//!
//! Every string is written next to its translations with one of the macros
//! below, which `match` on [`Lang`] without a wildcard arm: adding a language
//! to the enum makes every string that misses it a compile error, and a
//! `format!`-style string whose arguments are not all used does not compile.
//! `tests.rs` additionally checks that no translation is empty, that
//! placeholders and technical tokens survive, and that the fonts have the
//! glyphs every translation needs.

use crate::core::types::{BusKind, FileCategory, FileHealth, FileSystemKind};

mod home;
mod locale;
mod messages;
mod warnings;

#[cfg(test)]
mod tests;

pub use locale::{initial_language, save_language, saved_language, system_language};

/// Picks the text for `$lang`: `t!(lang; en: .., tr: .., de: .., es: .., pt: .., fr: .., ru: ..)`.
/// Each arm is an expression, so a language may build its text with `format!`.
macro_rules! t {
    (
        $lang:expr;
        en: $en:expr,
        tr: $tr:expr,
        de: $de:expr,
        es: $es:expr,
        pt: $pt:expr,
        fr: $fr:expr,
        ru: $ru:expr $(,)?
    ) => {
        match $lang {
            $crate::i18n::Lang::En => $en,
            $crate::i18n::Lang::Tr => $tr,
            $crate::i18n::Lang::De => $de,
            $crate::i18n::Lang::Es => $es,
            $crate::i18n::Lang::Pt => $pt,
            $crate::i18n::Lang::Fr => $fr,
            $crate::i18n::Lang::Ru => $ru,
        }
    };
}

/// Like [`t!`], but every arm is a format string over the same arguments:
/// `tf!(lang, (a, b); en: "{0} of {1}", tr: "{0} / {1}", ..)`. Use positional
/// `{0}` / `{1}` placeholders so a language can reorder them.
macro_rules! tf {
    (
        $lang:expr, ($($arg:expr),* $(,)?);
        en: $en:literal,
        tr: $tr:literal,
        de: $de:literal,
        es: $es:literal,
        pt: $pt:literal,
        fr: $fr:literal,
        ru: $ru:literal $(,)?
    ) => {
        match $lang {
            $crate::i18n::Lang::En => format!($en, $($arg),*),
            $crate::i18n::Lang::Tr => format!($tr, $($arg),*),
            $crate::i18n::Lang::De => format!($de, $($arg),*),
            $crate::i18n::Lang::Es => format!($es, $($arg),*),
            $crate::i18n::Lang::Pt => format!($pt, $($arg),*),
            $crate::i18n::Lang::Fr => format!($fr, $($arg),*),
            $crate::i18n::Lang::Ru => format!($ru, $($arg),*),
        }
    };
}

/// Defines argument-less strings as `fn name(self) -> &'static str` and a
/// catalog function listing them all (`$catalog`), so the tests see every
/// string defined this way without a hand-kept list.
macro_rules! plain_strings {
    (
        $catalog:ident;
        $(
            $(#[$meta:meta])*
            $name:ident {
                en: $en:expr,
                tr: $tr:expr,
                de: $de:expr,
                es: $es:expr,
                pt: $pt:expr,
                fr: $fr:expr,
                ru: $ru:expr $(,)?
            }
        )*
    ) => {
        impl $crate::i18n::Lang {
            $(
                $(#[$meta])*
                pub fn $name(self) -> &'static str {
                    t!(self; en: $en, tr: $tr, de: $de, es: $es, pt: $pt, fr: $fr, ru: $ru)
                }
            )*

            /// Name and text of every string of this group, for the tests.
            #[cfg(test)]
            pub(crate) fn $catalog(self) -> Vec<(&'static str, &'static str)> {
                vec![$((stringify!($name), self.$name())),*]
            }
        }
    };
}
pub(crate) use plain_strings;
pub(crate) use t;
pub(crate) use tf;

/// The languages the GUI can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    En,
    Tr,
    De,
    Es,
    /// Brazilian Portuguese; every other Portuguese locale maps here too.
    Pt,
    Fr,
    Ru,
}

/// Things the GUI counts, so a count and its noun agree in every language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Noun {
    File,
    Folder,
    Partition,
    SlowRead,
}

impl Lang {
    /// The order of the language picker.
    pub const ALL: [Lang; 7] = [
        Lang::De,
        Lang::Es,
        Lang::Pt,
        Lang::Fr,
        Lang::Ru,
        Lang::Tr,
        Lang::En,
    ];

    /// The language's name in that language, shown in the picker.
    pub fn native_name(self) -> &'static str {
        match self {
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::Pt => "Português (Brasil)",
            Self::Fr => "Français",
            Self::Ru => "Русский",
            Self::Tr => "Türkçe",
            Self::En => "English",
        }
    }

    /// `[one, few, many]` forms of `noun`; languages with only two forms
    /// repeat the plural.
    fn noun_forms(self, noun: Noun) -> [&'static str; 3] {
        match noun {
            Noun::File => t!(self;
                en: ["file", "files", "files"],
                tr: ["dosya", "dosya", "dosya"],
                de: ["Datei", "Dateien", "Dateien"],
                es: ["archivo", "archivos", "archivos"],
                pt: ["arquivo", "arquivos", "arquivos"],
                fr: ["fichier", "fichiers", "fichiers"],
                ru: ["файл", "файла", "файлов"],
            ),
            Noun::Folder => t!(self;
                en: ["folder", "folders", "folders"],
                tr: ["klasör", "klasör", "klasör"],
                de: ["Ordner", "Ordner", "Ordner"],
                es: ["carpeta", "carpetas", "carpetas"],
                pt: ["pasta", "pastas", "pastas"],
                fr: ["dossier", "dossiers", "dossiers"],
                ru: ["папка", "папки", "папок"],
            ),
            Noun::Partition => t!(self;
                en: ["partition", "partitions", "partitions"],
                tr: ["bölüm", "bölüm", "bölüm"],
                de: ["Partition", "Partitionen", "Partitionen"],
                es: ["partición", "particiones", "particiones"],
                pt: ["partição", "partições", "partições"],
                fr: ["partition", "partitions", "partitions"],
                ru: ["раздел", "раздела", "разделов"],
            ),
            Noun::SlowRead => t!(self;
                en: ["slow read", "slow reads", "slow reads"],
                tr: ["yavaş okuma", "yavaş okuma", "yavaş okuma"],
                de: ["langsamer Lesevorgang", "langsame Lesevorgänge", "langsame Lesevorgänge"],
                es: ["lectura lenta", "lecturas lentas", "lecturas lentas"],
                pt: ["leitura lenta", "leituras lentas", "leituras lentas"],
                fr: ["lecture lente", "lectures lentes", "lectures lentes"],
                ru: ["медленное чтение", "медленных чтения", "медленных чтений"],
            ),
        }
    }

    /// "3 files": `n` with the form of `noun` that agrees with it.
    pub(crate) fn count(self, n: u64, noun: Noun) -> String {
        let [one, few, many] = self.noun_forms(noun);
        let form = match self {
            Self::Ru => {
                if n % 10 == 1 && n % 100 != 11 {
                    one
                } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
                    few
                } else {
                    many
                }
            }
            Self::Fr => {
                if n < 2 {
                    one
                } else {
                    many
                }
            }
            Self::Tr => one,
            _ => {
                if n == 1 {
                    one
                } else {
                    many
                }
            }
        };
        format!("{} {}", n, form)
    }

    /// [`count`](Self::count) for a number taken from a core message; text
    /// that is not a number is shown as it is with the plural form.
    pub(crate) fn count_str(self, raw: &str, noun: Noun) -> String {
        match raw.parse::<u64>() {
            Ok(n) => self.count(n, noun),
            Err(_) => format!("{} {}", raw, self.noun_forms(noun)[2]),
        }
    }

    /// Label of a file health state (the CLI prints the English ones itself).
    pub fn health(self, health: FileHealth) -> &'static str {
        match health {
            FileHealth::Intact => t!(self;
                en: "Intact", tr: "Sağlam", de: "Intakt", es: "Intacto",
                pt: "Íntegro", fr: "Intact", ru: "Целый"),
            FileHealth::Resident => t!(self;
                en: "Resident (MFT)", tr: "Yerleşik (MFT)", de: "Resident (MFT)",
                es: "Residente (MFT)", pt: "Residente (MFT)", fr: "Résident (MFT)",
                ru: "Резидентный (MFT)"),
            FileHealth::ZeroByte => t!(self;
                en: "0 Bytes", tr: "0 Bayt", de: "0 Bytes", es: "0 bytes",
                pt: "0 byte", fr: "0 octet", ru: "0 байт"),
            FileHealth::LikelyTrimmedZero => t!(self;
                en: "TRIM (Zeroed)", tr: "TRIM (Boş)", de: "TRIM (genullt)",
                es: "TRIM (a cero)", pt: "TRIM (zerado)", fr: "TRIM (mis à zéro)",
                ru: "TRIM (обнулён)"),
            FileHealth::PartialOrCorrupted => t!(self;
                en: "Partial / Risky", tr: "Kısmi / Riskli", de: "Teilweise / Riskant",
                es: "Parcial / Arriesgado", pt: "Parcial / Arriscado",
                fr: "Partiel / Risqué", ru: "Частично / Риск"),
            FileHealth::Overwritten => t!(self;
                en: "Overwritten", tr: "Üzerine Yazılmış", de: "Überschrieben",
                es: "Sobrescrito", pt: "Sobrescrito", fr: "Écrasé", ru: "Перезаписан"),
            FileHealth::Existing => t!(self;
                en: "Existing (Not Deleted)", tr: "Mevcut (Silinmemiş)",
                de: "Vorhanden (nicht gelöscht)", es: "Existente (no eliminado)",
                pt: "Existente (não excluído)", fr: "Existant (non supprimé)",
                ru: "Существует (не удалён)"),
            FileHealth::NameOnly => t!(self;
                en: "Name Only", tr: "Yalnızca Ad", de: "Nur Name", es: "Solo nombre",
                pt: "Só o nome", fr: "Nom seul", ru: "Только имя"),
        }
    }

    /// Label of a file category filter pill.
    pub fn category(self, category: FileCategory) -> &'static str {
        match category {
            FileCategory::All => t!(self;
                en: "All", tr: "Tümü", de: "Alle", es: "Todos", pt: "Todos",
                fr: "Tous", ru: "Все"),
            FileCategory::Images => t!(self;
                en: "Photos", tr: "Fotoğraf", de: "Fotos", es: "Fotos", pt: "Fotos",
                fr: "Photos", ru: "Фото"),
            FileCategory::Documents => t!(self;
                en: "Docs", tr: "Belgeler", de: "Dokumente", es: "Docs", pt: "Docs",
                fr: "Docs", ru: "Документы"),
            FileCategory::VideosAudio => t!(self;
                en: "Video / Audio", tr: "Video / Ses", de: "Video / Audio",
                es: "Vídeo / Audio", pt: "Vídeo / Áudio", fr: "Vidéo / Audio",
                ru: "Видео / Аудио"),
            FileCategory::Archives => t!(self;
                en: "Archives", tr: "Arşiv", de: "Archive", es: "Comprimidos",
                pt: "Compactados", fr: "Archives", ru: "Архивы"),
            FileCategory::CodeConfig => t!(self;
                en: "Code / Cfg", tr: "Kod / Ayar", de: "Code / Konfig",
                es: "Código / Config", pt: "Código / Config", fr: "Code / Config",
                ru: "Код / Настр."),
            FileCategory::Other => t!(self;
                en: "Other", tr: "Diğer", de: "Sonstige", es: "Otros", pt: "Outros",
                fr: "Autres", ru: "Другое"),
        }
    }

    /// Label of a storage bus on a source card.
    pub fn bus_kind(self, bus: BusKind) -> &'static str {
        match bus {
            BusKind::Nvme => "NVMe SSD",
            BusKind::Sata => "SATA",
            BusKind::Usb => "USB",
            BusKind::SdMmc => t!(self;
                en: "SD / Memory Card", tr: "SD / Hafıza Kartı", de: "SD / Speicherkarte",
                es: "SD / Tarjeta de memoria", pt: "SD / Cartão de memória",
                fr: "SD / Carte mémoire", ru: "SD / Карта памяти"),
            BusKind::Virtual => t!(self;
                en: "Virtual", tr: "Sanal Disk", de: "Virtuell", es: "Virtual",
                pt: "Virtual", fr: "Virtuel", ru: "Виртуальный"),
            BusKind::ImageFile => t!(self;
                en: "Disk Image", tr: "Disk İmajı", de: "Disk-Image",
                es: "Imagen de disco", pt: "Imagem de disco", fr: "Image disque",
                ru: "Образ диска"),
            BusKind::Other => t!(self;
                en: "Disk", tr: "Disk", de: "Datenträger", es: "Disco", pt: "Disco",
                fr: "Disque", ru: "Диск"),
        }
    }

    /// Label of a file system on a source card (only "unknown" has a translation).
    pub fn fs_kind(self, fs: FileSystemKind) -> &'static str {
        match fs {
            FileSystemKind::Unknown => t!(self;
                en: "Unknown", tr: "Bilinmiyor", de: "Unbekannt", es: "Desconocido",
                pt: "Desconhecido", fr: "Inconnu", ru: "Неизвестно"),
            other => other.as_str(),
        }
    }
}
