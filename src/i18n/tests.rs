//! Guards for the translations: a string added for one language and forgotten
//! in another does not compile (see the macros in `i18n.rs`); these tests catch
//! what the compiler cannot, such as empty or untouched text, lost placeholders,
//! changed technical tokens and characters the fonts cannot draw.

use super::*;
use crate::core::imaging::ImageSummary;
use crate::core::types::{format_bytes, RecoverSummary};
use std::path::PathBuf;

/// Every argument-less string of every group, as `(name, text)`.
fn plain(lang: Lang) -> Vec<(&'static str, &'static str)> {
    let mut all = lang.plain_home();
    all.extend(lang.plain_messages());
    #[cfg(feature = "donate-link")]
    all.extend(lang.plain_donate());
    all
}

/// A string that takes arguments, called with recognisable ones.
struct Sample {
    name: &'static str,
    text: String,
    /// Pieces of the arguments that must show up in the text.
    needles: Vec<String>,
}

fn sample(name: &'static str, text: String, needles: &[&str]) -> Sample {
    Sample {
        name,
        text,
        needles: needles.iter().map(|n| n.to_string()).collect(),
    }
}

/// Core warnings as the scan core words them, with the numbers they carry.
const WARNINGS: &[(&str, &[&str])] = &[
    ("No deleted $MFT records with intact data streams were found.", &["$MFT"]),
    ("No deleted exFAT directory entries found; try Deep Carving.", &["exFAT"]),
    ("No deleted FAT32 directory entries found; try Deep Carving.", &["FAT32"]),
    ("No deleted ext2/3/4 entries found; try Deep Carving.", &["ext2/3/4"]),
    (
        "ReFS: deleted files were searched for in the drive's metadata areas. For a deeper search tick \"Also find files from before a format\".",
        &["ReFS"],
    ),
    ("ReFS: 3 folders could not be read completely", &["ReFS", "3"]),
    (
        "Unknown/RAW filesystem: try Find Lost Partitions, or Deep Carving to recover by file signatures.",
        &["RAW"],
    ),
    ("NTFS scan note: $Bitmap unreadable, NOTE_A", &["NTFS", "NOTE_A"]),
    ("ext2/3/4 scan note: NOTE_A", &["ext2/3/4", "NOTE_A"]),
    ("exFAT scan note: NOTE_A", &["exFAT", "NOTE_A"]),
    ("FAT32 scan note: NOTE_A", &["FAT32", "NOTE_A"]),
    ("Carving note: NOTE_A", &["NOTE_A"]),
    ("Primary superblock damaged; using backup from group 4111", &["4111"]),
    (
        "Primary group descriptors damaged; using backup from group 4111",
        &["4111"],
    ),
    (
        "Old file records: 4111 files from before a format are listed under _OldRecords",
        &["4111", "_OldRecords"],
    ),
    (
        "Old file records: only 4111 of 4222 checked files start as their type should; many may be unreadable",
        &["4111", "4222"],
    ),
    (
        "Old file records scan note: NOTE_A",
        &["NOTE_A"],
    ),
    (
        "Carved duplicates hidden: 4111 (already found by name)",
        &["4111"],
    ),
    (
        "Shadow copy: 4111 files hidden (same as on C: today, deleted before the snapshot, Windows/program files, caches, logs); tick \"Also list files that are not deleted\" to see all.",
        &["4111"],
    ),
    (
        "Name-only entries from folder indexes: 4111 shown, 4222 hidden (system/cache files) (their data is gone)",
        &["4111", "4222"],
    ),
    ("Name-only entries from folder indexes: 4111 (their data is gone)", &["4111"]),
    (
        "Name-only entries from ext4 directories: 4111 shown, 4222 hidden (system/cache files) (their data is gone)",
        &["ext4", "4111", "4222"],
    ),
    (
        "ext4 journal: 4111 files recovered from older copies of their inodes",
        &["ext4", "4111"],
    ),
    (
        "ext4 journal: only the first 4111 MiB of the journal were read",
        &["ext4", "4111", "MiB"],
    ),
    (
        "ext4 journal: lookup limit reached; some older copies were not checked",
        &["ext4"],
    ),
    (
        "ext4 journal: an external journal is not supported; older copies of deleted files were not searched",
        &["ext4"],
    ),
    ("ext4: 4111 encrypted files or folders were skipped", &["ext4", "4111"]),
    (
        "ext4: the device is smaller than the file system; the missing part was not scanned",
        &["ext4"],
    ),
    (
        "ext4: the file system was not cleanly unmounted (its journal was not replayed); results may be out of date",
        &["ext4"],
    ),
    (
        "ext4: the root directory is unreadable; only inode-table results are listed",
        &["ext4"],
    ),
    (
        "Deep scan stopped early (progress saved): scan the same source again with the same settings to continue where it left off (CLI: --resume).",
        &[],
    ),
    (
        "Free space map unavailable (unknown or damaged file system); scanned the whole device.",
        &[],
    ),
    ("Unreadable sectors skipped: 4111 (read as zeros)", &["4111"]),
];

const STAGES: &[&str] = &[
    "MFT",
    "NTFS Tree",
    "Deep Carving",
    "exFAT",
    "FAT32",
    "Lost Partition Search",
    "Imaging",
    "Comparing",
    "NTFS Index",
    "NTFS Journal",
    "Old Records",
    "Video Pieces",
    "ext4",
    "ext4 Journal",
    "ext4 Inodes",
];

const SOURCES: &[(&str, &[&str])] = &[
    ("Carved @ 0x1F00", &["0x1F00"]),
    ("exFAT clus #4111", &["exFAT", "4111"]),
    ("FAT32 clus #4111", &["FAT32", "4111"]),
    ("ext4 journal inode #4111", &["ext4", "4111"]),
    ("ext4 dir entry", &["ext4"]),
    ("Index", &[]),
    ("Index -> MFT #4111", &["MFT", "4111"]),
    ("USN journal -> MFT #4111", &["USN", "4111"]),
    ("$LogFile -> MFT #4111", &["$LogFile", "4111"]),
];

fn image_summary(complete: bool) -> ImageSummary {
    ImageSummary {
        total_bytes: 9_000_000_000,
        good_bytes: if complete {
            8_900_000_000
        } else {
            5_000_000_000
        },
        bad_bytes: 100_000_000,
        remaining_bytes: if complete { 0 } else { 3_900_000_000 },
        cancelled: !complete,
        map_path: PathBuf::from("MAP_Y.map"),
        slow_events: 4111,
        ..ImageSummary::default()
    }
}

fn recover_summary() -> RecoverSummary {
    RecoverSummary {
        recovered_intact: 4111,
        recovered_partial: 4222,
        recovered_overwritten: 4666,
        recovered_zero_size: 4333,
        separated_trimmed: 4444,
        skipped_errors: 4555,
        bytes_written: 7_000_000,
        elapsed_secs: 12.5,
        ..RecoverSummary::default()
    }
}

/// Every string that takes arguments, called once with recognisable values.
fn samples(lang: Lang) -> Vec<Sample> {
    let mut v = vec![
        sample(
            "volume_blocked_body",
            lang.volume_blocked_body("DRIVE_X"),
            &["DRIVE_X", "BitLocker"],
        ),
        sample(
            "volume_blocked_failed",
            lang.volume_blocked_failed("DRIVE_X", "WHY_Y"),
            &["DRIVE_X", "WHY_Y", "BitLocker"],
        ),
        sample(
            "resume_body",
            lang.resume_body("NAME_X", 47, 4111, "SAVED_Z"),
            &["NAME_X", "47", "4111", "SAVED_Z"],
        ),
        sample(
            "resume_continue",
            lang.resume_continue(47, 4111),
            &["47", "4111"],
        ),
        sample(
            "resume_home_notice",
            lang.resume_home_notice("NAME_X", 47),
            &["NAME_X", "47"],
        ),
        sample("img_pass_label 1", lang.img_pass_label(1, 0, 0), &["1/3"]),
        sample("img_pass_label 2", lang.img_pass_label(2, 0, 0), &["2/3"]),
        sample(
            "img_pass_label 3",
            lang.img_pass_label(3, 41, 52),
            &["3/3", "41", "52"],
        ),
        sample(
            "img_detail",
            lang.img_detail("PASS_A", "GOOD_B", "LEFT_C", "SPEED_D"),
            &["PASS_A", "GOOD_B", "LEFT_C", "SPEED_D"],
        ),
        sample("img_bad_pill", lang.img_bad_pill("BAD_A"), &["BAD_A"]),
        sample(
            "img_resume_notice",
            lang.img_resume_notice("GOOD_B"),
            &["GOOD_B"],
        ),
        sample(
            "img_exists_no_map",
            lang.img_exists_no_map("PATH_A"),
            &["PATH_A", ".map"],
        ),
        sample("found_files_pill", lang.found_files_pill(4111), &["4111"]),
        sample(
            "found_partitions_pill",
            lang.found_partitions_pill(4111),
            &["4111"],
        ),
        sample(
            "partitions_found_notice",
            lang.partitions_found_notice(4111),
            &["4111"],
        ),
        sample(
            "partition_table_saved",
            lang.partition_table_saved("TABLE_A", 4111, "REPORT_B", "SECT_C"),
            &["TABLE_A", "4111", "REPORT_B", "SECT_C"],
        ),
        sample(
            "partition_table_failed",
            lang.partition_table_failed("ERR_A"),
            &["ERR_A"],
        ),
        sample("scan_saved", lang.scan_saved("PATH_A"), &["PATH_A"]),
        sample(
            "scan_save_failed",
            lang.scan_save_failed("ERR_A"),
            &["ERR_A"],
        ),
        sample("scan_opened", lang.scan_opened("PATH_A"), &["PATH_A"]),
        sample(
            "scan_open_failed",
            lang.scan_open_failed("ERR_A"),
            &["ERR_A"],
        ),
        sample(
            "source_unavailable",
            lang.source_unavailable("NAME_A"),
            &["NAME_A"],
        ),
        sample(
            "folder_not_mounted",
            lang.folder_not_mounted("DIR_A"),
            &["DIR_A"],
        ),
        sample(
            "recovered_checked",
            lang.recovered_checked(4111, 4222),
            &["4111", "4222"],
        ),
        sample(
            "selected_files",
            lang.selected_files(4111, "SIZE_A"),
            &["4111", "SIZE_A"],
        ),
        sample(
            "localize_detail",
            lang.localize_detail("4111 dirs"),
            &["4111"],
        ),
        sample(
            "localize_detail (other)",
            lang.localize_detail("3/9 MB"),
            &["3/9 MB"],
        ),
    ];

    let bytes = format_bytes;
    let complete = image_summary(true);
    v.push(sample(
        "img_summary (complete)",
        lang.img_summary(&complete, "OUT_X"),
        &[
            "OUT_X",
            &bytes(complete.good_bytes),
            &bytes(complete.total_bytes),
            &bytes(complete.bad_bytes),
            "4111",
            "MAP_Y.map",
        ],
    ));
    let partial = image_summary(false);
    v.push(sample(
        "img_summary (partial)",
        lang.img_summary(&partial, "OUT_X"),
        &[
            "OUT_X",
            &bytes(partial.good_bytes),
            &bytes(partial.total_bytes),
            &bytes(partial.bad_bytes),
            &bytes(partial.remaining_bytes),
            "4111",
            "MAP_Y.map",
        ],
    ));
    v.push(sample(
        "recovered_summary",
        lang.recovered_summary(&recover_summary()),
        &[
            "4111",
            "4222",
            "4333",
            "4444",
            "4555",
            "4666",
            &bytes(7_000_000),
            "12.5",
            "TRIM",
        ],
    ));

    v.push(sample(
        "image_open_failed",
        lang.image_open_failed("WHY_X"),
        &["WHY_X"],
    ));
    v.push(sample("time_left (minutes)", lang.time_left(720), &["12"]));
    v.push(sample(
        "time_left (hours)",
        lang.time_left(7_500),
        &["2", "5"],
    ));

    for (warning, needles) in WARNINGS {
        v.push(sample(
            "localize_warning",
            lang.localize_warning(warning),
            needles,
        ));
    }
    for stage in STAGES {
        v.push(sample("localize_stage", lang.localize_stage(stage), &[]));
    }
    for (src, needles) in SOURCES {
        v.push(sample(
            "localize_source_desc",
            lang.localize_source_desc(src),
            needles,
        ));
    }
    v
}

const ALL_HEALTH: [FileHealth; 8] = [
    FileHealth::Intact,
    FileHealth::Resident,
    FileHealth::ZeroByte,
    FileHealth::LikelyTrimmedZero,
    FileHealth::PartialOrCorrupted,
    FileHealth::Overwritten,
    FileHealth::Existing,
    FileHealth::NameOnly,
];

const ALL_CATEGORIES: [FileCategory; 7] = [
    FileCategory::All,
    FileCategory::Images,
    FileCategory::Documents,
    FileCategory::VideosAudio,
    FileCategory::Archives,
    FileCategory::CodeConfig,
    FileCategory::Other,
];

const ALL_BUSES: [BusKind; 7] = [
    BusKind::Nvme,
    BusKind::Sata,
    BusKind::Usb,
    BusKind::SdMmc,
    BusKind::Virtual,
    BusKind::ImageFile,
    BusKind::Other,
];

const ALL_FILE_SYSTEMS: [FileSystemKind; 6] = [
    FileSystemKind::Ntfs,
    FileSystemKind::ExFat,
    FileSystemKind::Fat32,
    FileSystemKind::Ext4,
    FileSystemKind::RawCarved,
    FileSystemKind::Unknown,
];

/// Labels of the file, health, category, bus and file system kinds.
fn labels(lang: Lang) -> Vec<&'static str> {
    let mut v = Vec::new();
    v.extend(ALL_HEALTH.map(|h| lang.health(h)));
    v.extend(ALL_CATEGORIES.map(|c| lang.category(c)));
    v.extend(ALL_BUSES.map(|b| lang.bus_kind(b)));
    v.extend(ALL_FILE_SYSTEMS.map(|f| lang.fs_kind(f)));
    v
}

/// Every text a language can show, for the font check.
fn all_texts(lang: Lang) -> Vec<String> {
    let mut v: Vec<String> = plain(lang).iter().map(|(_, t)| t.to_string()).collect();
    v.extend(labels(lang).iter().map(|t| t.to_string()));
    v.extend(samples(lang).into_iter().map(|s| s.text));
    v.push(lang.native_name().to_string());
    v.push(lang.img_summary_ready().to_string());
    v
}

#[test]
fn plain_strings_are_filled_in_for_every_language() {
    let english = plain(Lang::En);
    assert!(english.len() >= 85, "catalog lost entries");
    let mut names: Vec<_> = english.iter().map(|(n, _)| *n).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "a string name is defined twice");

    for lang in Lang::ALL {
        let strings = plain(lang);
        assert_eq!(strings.len(), english.len());
        for ((name, text), (en_name, _)) in strings.iter().zip(&english) {
            assert_eq!(name, en_name);
            assert!(!text.trim().is_empty(), "{lang:?} {name} is empty");
            assert_eq!(*text, text.trim(), "{lang:?} {name} has stray spaces");
            assert!(
                !text.contains(['{', '}']),
                "{lang:?} {name} has a placeholder in a plain string"
            );
        }
    }
}

/// Technical words and symbols that must survive translation unchanged.
const TOKENS: &[&str] = &[
    "NTFS",
    "exFAT",
    "FAT32",
    "ext4",
    "ext2/3/4",
    "BitLocker",
    "TRIM",
    "RAW",
    "SHA-256",
    "CRC",
    "MBR",
    "GPT",
    "MP4",
    "PDF",
    "ZIP",
    "Office",
    "SSD",
    "HDD",
    "USB",
    "SD",
    "Windows",
    "OpenGL",
    "GitHub",
    "OpenRecover",
    "openrecover",
    ".img",
    ".dd",
    ".raw",
    ".map",
    "C:/D:",
    "→",
    "←",
    "♥",
    "+ ",
    "...",
];

#[test]
fn technical_tokens_survive_translation() {
    let english = plain(Lang::En);
    for lang in Lang::ALL {
        for ((name, text), (_, en)) in plain(lang).iter().zip(&english) {
            for token in TOKENS {
                // A Turkish original predates this check and drops one ellipsis.
                if en.contains(token) && !text.contains(token) {
                    assert!(
                        lang == Lang::Tr && *token == "...",
                        "{lang:?} {name} lost {token:?}: {text}"
                    );
                }
            }
        }
    }
}

/// Strings that are the same word in English and another language.
const SAME_AS_ENGLISH: &[&str] = &[
    "col_name",      // de: Name
    "folders_title", // checked by the Turkish original
    "btn_folders",
    "btn_back_sources", // fr: ← Sources
    "col_source",       // fr: Source
    "title_admin_ok",
    "btn_refresh",
    "secs_unit",
    "resume_cancel",
    "volume_blocked_cancel",
    "mode_quick",
];

#[test]
fn nothing_is_left_in_english() {
    let english = plain(Lang::En);
    for lang in Lang::ALL {
        if lang == Lang::En {
            continue;
        }
        for ((name, text), (_, en)) in plain(lang).iter().zip(&english) {
            if text == en && !SAME_AS_ENGLISH.contains(name) {
                // Words that cannot differ: a short brand or token only.
                assert!(
                    en.chars().count() <= 12 && !en.contains(' '),
                    "{lang:?} {name} is still the English text: {text}"
                );
            }
        }
    }
}

#[test]
fn argument_strings_keep_their_arguments() {
    for lang in Lang::ALL {
        for s in samples(lang) {
            assert!(!s.text.trim().is_empty(), "{lang:?} {} is empty", s.name);
            assert!(
                !s.text.contains(['{', '}']),
                "{lang:?} {} has a placeholder left: {}",
                s.name,
                s.text
            );
            for needle in &s.needles {
                assert!(
                    s.text.contains(needle.as_str()),
                    "{lang:?} {} lost {needle:?}: {}",
                    s.name,
                    s.text
                );
            }
        }
    }
}

#[test]
fn core_texts_are_translated_but_english_stays_as_it_is() {
    for (warning, _) in WARNINGS {
        assert_eq!(Lang::En.localize_warning(warning), *warning);
        for lang in Lang::ALL.into_iter().filter(|l| *l != Lang::En) {
            assert_ne!(
                lang.localize_warning(warning),
                *warning,
                "{lang:?} does not translate: {warning}"
            );
        }
    }
    for stage in STAGES {
        for lang in Lang::ALL {
            assert_ne!(lang.localize_stage(stage), *stage, "{lang:?} {stage}");
        }
    }
    for (src, _) in SOURCES {
        assert_eq!(Lang::En.localize_source_desc(src), *src);
    }
    // A text the core adds later, or that has no entry, is shown as it is.
    for lang in Lang::ALL {
        assert_eq!(
            lang.localize_warning("Something new: 5"),
            "Something new: 5"
        );
        assert_eq!(
            lang.localize_warning("ext4: something new"),
            "ext4: something new"
        );
        assert_eq!(lang.localize_stage("Brand New"), "Brand New");
        assert_eq!(lang.localize_source_desc("MFT #5"), "MFT #5");
        assert_eq!(lang.localize_detail("12/40"), "12/40");
    }
}

#[test]
fn deep_scan_name_matches_the_hints_that_quote_it() {
    for lang in Lang::ALL {
        assert!(
            lang.empty_hint().contains(lang.mode_carve()),
            "{lang:?} empty_hint does not quote {}",
            lang.mode_carve()
        );
        assert_eq!(lang.localize_stage("Deep Carving"), lang.mode_carve());
        // The warnings point at the mode and at the option by their labels.
        let w = lang.localize_warning(
            "Unknown/RAW filesystem: try Find Lost Partitions, or Deep Carving to recover by file signatures.",
        );
        assert!(
            lang == Lang::En
                || (w.contains(lang.mode_carve()) && w.contains(lang.btn_find_partitions())),
            "{lang:?}: {w}"
        );
        let w = lang.localize_warning("Shadow copy: 5 files hidden (x)");
        assert!(
            lang == Lang::En || w.contains(lang.opt_include_existing()),
            "{lang:?}: {w}"
        );
    }
}

#[test]
fn labels_exist_and_english_turkish_match_the_core() {
    for lang in Lang::ALL {
        for label in labels(lang) {
            assert!(!label.trim().is_empty(), "{lang:?} has an empty label");
        }
    }
    for (en, tr) in [(false, Lang::En), (true, Lang::Tr)] {
        for h in ALL_HEALTH {
            assert_eq!(tr.health(h), h.label(en));
        }
        for c in ALL_CATEGORIES {
            assert_eq!(tr.category(c), c.label(en));
        }
        for b in ALL_BUSES {
            assert_eq!(tr.bus_kind(b), b.label(en));
        }
        for f in ALL_FILE_SYSTEMS {
            assert_eq!(tr.fs_kind(f), f.label(en));
        }
    }
}

#[test]
fn turkish_and_english_wording_is_unchanged() {
    // A few of the longest strings, as they read before the other languages came.
    let t = Lang::Tr;
    assert_eq!(
        t.resume_body("D:", 40, 7, "2026-01-02 03:04"),
        "D: için yapılan bir tarama %40 noktasında yarım kalmış (7 dosya bulundu, kayıt: 2026-01-02 03:04).\n\nKaldığı yerden devam edebilir ya da baştan başlayabilirsiniz."
    );
    assert_eq!(
        Lang::En.resume_body("D:", 40, 7, "2026-01-02 03:04"),
        "A scan of D: stopped at 40% (7 files found so far, saved 2026-01-02 03:04).\n\nContinue where it left off, or start over?"
    );
    assert_eq!(
        t.localize_warning("Shadow copy: 12 files hidden (same as on C: today, ...); tick \"Also list files that are not deleted\" to see all."),
        "Gölge kopya: 12 dosya gizlendi (bugün de aynı olanlar, anlık görüntüden önce zaten silinmiş olanlar, Windows/program dosyaları, önbellek ve log dosyaları). Hepsini görmek için \"Silinmemiş dosyaları da listele\" seçeneğini işaretleyin."
    );
    assert_eq!(
        t.localize_warning("Name-only entries from folder indexes: 5 shown, 9 hidden (system/cache files) (their data is gone)"),
        "Klasör indekslerinden ve günlüklerden yalnızca adı kalmış 5 dosya bulundu (verileri gitmiş); 9 sistem/önbellek dosyası gizlendi"
    );
    assert_eq!(
        t.localize_warning("Name-only entries from folder indexes: 5"),
        "Klasör indekslerinden ve günlüklerden yalnızca adı kalmış 5 dosya bulundu (verileri gitmiş)"
    );
    assert_eq!(
        t.localize_warning("Name-only entries from ext4 directories: 5 shown, 9 hidden (system/cache files) (x)"),
        "ext4 klasörlerinden yalnızca adı kalmış 5 dosya bulundu (verileri gitmiş); 9 sistem/önbellek dosyası gizlendi"
    );
    assert_eq!(
        t.localize_warning("Carved duplicates hidden: 3 (already found by name)"),
        "Adıyla zaten bulunan 3 dosyanın derin tarama kopyası gizlendi"
    );
    assert_eq!(
        t.localize_warning("ext4 journal: 3 files recovered from older copies of their inodes"),
        "ext4 günlüğü: 3 dosya, inode'larının günlükte kalan eski kopyalarından kurtarıldı"
    );
    assert_eq!(
        t.localize_warning("ext4 journal: only the first 64 MiB of the journal were read"),
        "ext4 günlüğü: günlüğün yalnızca ilk 64 MiB'ı okundu"
    );
    assert_eq!(
        t.localize_warning("ext4: 3 encrypted files or folders were skipped"),
        "ext4: 3 şifreli dosya veya klasör atlandı"
    );
    assert_eq!(
        t.localize_warning("Unreadable sectors skipped: 8 (read as zeros)"),
        "Okunamayan 8 sektör atlandı (sıfır olarak okundu)"
    );
    assert_eq!(
        t.localize_warning("Primary superblock damaged; using backup from group 1"),
        "Birincil süper blok hasarlı; 1 numaralı gruptaki yedek kullanıldı"
    );
    assert_eq!(
        t.localize_warning("exFAT scan note: abc"),
        "exFAT tarama notu: abc"
    );
    assert_eq!(
        t.localize_warning("No deleted ext2/3/4 entries found; try Deep Carving."),
        "Silinmiş ext2/3/4 dizin kaydı bulunamadı; Derin Tarama modunu deneyebilirsiniz."
    );
    assert_eq!(t.localize_detail("12 dirs"), "12 klasör");
    assert_eq!(Lang::En.localize_detail("12 dirs"), "12 dirs");
    assert_eq!(t.localize_stage("Imaging"), "Disk İmajı Alınıyor");
    assert_eq!(
        t.localize_source_desc("Index -> MFT #7"),
        "İndeks -> MFT #7"
    );
    assert_eq!(t.localize_source_desc("Carved @ 0x10"), "İmza @ 0x10");
    assert_eq!(
        t.img_pass_label(3, 2, 5),
        "Tur 3/3: bozuk sektörleri yeniden dene (2/5)"
    );
    assert_eq!(
        Lang::En.img_pass_label(3, 2, 5),
        "Pass 3/3: retrying bad sectors (2/5)"
    );
    assert_eq!(
        t.img_detail("P", "1 MB", "2 MB", "3 MB"),
        "P · 1 MB okundu · 2 MB kaldı · 3 MB/sn"
    );
    assert_eq!(
        t.recovered_summary(&recover_summary()),
        "Kurtarıldı: 4111 sağlam (6.7 MB) · 4222 eksik · 4666 üzerine yazılmış · 4333 sıfır bayt · 4444 TRIM ayrıldı · 4555 hata (12.5 sn)"
    );
    assert_eq!(
        Lang::En.recovered_summary(&recover_summary()),
        "Recovered: 4111 intact (6.7 MB) · 4222 partial · 4666 overwritten · 4333 zero-byte · 4444 TRIM separated · 4555 errors (12.5s)"
    );
    assert_eq!(t.selected_files(3, "1 MB"), "Seçili: 3 dosya (1 MB)");
    assert_eq!(
        Lang::En.selected_files(3, "1 MB"),
        "Selected: 3 files (1 MB)"
    );
    assert_eq!(
        Lang::En.partitions_found_notice(2),
        "Found 2 partition(s) and added them to the sources. The first one is selected; scan it now."
    );
    assert_eq!(
        t.partition_table_saved("GPT", 3, "r.txt", "s.bin"),
        "Bölüm tablosu kaydedildi (GPT, 3 bölüm): r.txt  +  s.bin"
    );
    let done = image_summary(true);
    assert_eq!(
        t.img_summary(&done, "o.img"),
        "İmaj hazır: o.img. 8.29 GB / 8.38 GB okundu, 95.4 MB okunamadı (imajda sıfır), 4111 yavaş okuma. Harita: MAP_Y.map. Kaynak listesine eklendi ve seçildi; şimdi taratabilirsiniz."
    );
    assert_eq!(
        Lang::En.img_summary(&image_summary(false), "o.img"),
        "Imaging stopped (partial image): o.img. 4.66 GB of 8.38 GB read, 95.4 MB unreadable (zeros in the image), 3.63 GB not read yet; pick the same image to continue, 4111 slow reads. Map: MAP_Y.map."
    );
}

#[test]
fn counts_agree_with_their_nouns() {
    let c = |lang: Lang, n| lang.count(n, Noun::File);
    // Russian: 1 файл, 2-4 файла, 5-20 файлов, then by the last digits.
    for (n, word) in [
        (0, "файлов"),
        (1, "файл"),
        (2, "файла"),
        (4, "файла"),
        (5, "файлов"),
        (11, "файлов"),
        (12, "файлов"),
        (14, "файлов"),
        (21, "файл"),
        (22, "файла"),
        (25, "файлов"),
        (101, "файл"),
        (111, "файлов"),
        (112, "файлов"),
    ] {
        assert_eq!(c(Lang::Ru, n), format!("{n} {word}"));
    }
    // French counts 0 and 1 as singular; German, Spanish and Portuguese only 1.
    assert_eq!(c(Lang::Fr, 0), "0 fichier");
    assert_eq!(c(Lang::Fr, 1), "1 fichier");
    assert_eq!(c(Lang::Fr, 2), "2 fichiers");
    assert_eq!(c(Lang::De, 1), "1 Datei");
    assert_eq!(c(Lang::De, 0), "0 Dateien");
    assert_eq!(c(Lang::Es, 1), "1 archivo");
    assert_eq!(c(Lang::Es, 3), "3 archivos");
    assert_eq!(c(Lang::Pt, 1), "1 arquivo");
    assert_eq!(c(Lang::Pt, 0), "0 arquivos");
    assert_eq!(c(Lang::Tr, 7), "7 dosya");
    assert_eq!(Lang::Ru.count_str("22", Noun::Partition), "22 раздела");
    assert_eq!(Lang::De.count_str("?", Noun::Folder), "? Ordner");
    assert_eq!(Lang::Ru.localize_detail("21 dirs"), "21 папка");
    assert_eq!(Lang::Fr.localize_detail("3 dirs"), "3 dossiers");
}

#[test]
fn the_picker_lists_every_language_by_its_own_name() {
    let names: Vec<_> = Lang::ALL.iter().map(|l| l.native_name()).collect();
    assert_eq!(
        names,
        [
            "Deutsch",
            "Español",
            "Português (Brasil)",
            "Français",
            "Русский",
            "Türkçe",
            "English"
        ]
    );
    // Seven distinct languages.
    for (i, a) in Lang::ALL.iter().enumerate() {
        for b in &Lang::ALL[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

/// Characters of every translation the GUI fonts cannot draw would show as boxes.
#[test]
fn fonts_cover_every_translation() {
    let ctx = eframe::egui::Context::default();
    ctx.set_fonts(crate::ui::fonts::definitions());
    // Fonts exist only after the first frame.
    let mut frame = ctx.run_ui(Default::default(), |_ui| {});
    frame.textures_delta.clear();

    let proportional = eframe::egui::FontId::proportional(14.0);
    let mut missing: Vec<(Lang, char)> = Vec::new();
    for lang in Lang::ALL {
        let mut chars: Vec<char> = all_texts(lang).iter().flat_map(|t| t.chars()).collect();
        chars.sort_unstable();
        chars.dedup();
        for c in chars {
            // Decorative symbols of the buttons need Segoe UI Symbol; on other
            // systems they come from a fallback font that may not be installed.
            if c.is_control() || (!cfg!(windows) && matches!(c, '♥' | '←' | '→')) {
                continue;
            }
            if !ctx.fonts_mut(|f| f.has_glyph(&proportional, c)) {
                missing.push((lang, c));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "no glyph in the GUI fonts for: {:?}",
        missing
            .iter()
            .map(|(l, c)| format!("{l:?} {c:?} U+{:04X}", *c as u32))
            .collect::<Vec<_>>()
    );
}

/// Buttons share rows, so a language must not be far wider than English.
#[test]
fn button_labels_stay_short() {
    let buttons: Vec<fn(Lang) -> &'static str> = vec![
        Lang::btn_refresh,
        Lang::btn_open_img,
        Lang::btn_open_scan,
        Lang::btn_save_scan,
        Lang::btn_elevate,
        Lang::btn_scan_folder,
        Lang::btn_find_partitions,
        Lang::btn_save_partition_table,
        Lang::btn_create_image,
        Lang::btn_start_scan,
        Lang::btn_stop_scan,
        Lang::btn_back_sources,
        Lang::btn_back_results,
        Lang::btn_thumbnails,
        Lang::btn_folders,
        Lang::hide_trimmed,
        Lang::btn_select_visible,
        Lang::btn_clear_sel,
        Lang::btn_browse,
        Lang::btn_recover,
        Lang::btn_open_dest,
        Lang::btn_open_report,
        Lang::resume_start_over,
        Lang::volume_blocked_cancel,
        Lang::btn_copy_report,
        Lang::btn_report_copied,
        Lang::btn_github_issues,
        Lang::btn_dismiss,
    ];
    for button in buttons {
        let en = button(Lang::En).chars().count();
        for lang in Lang::ALL {
            let n = button(lang).chars().count();
            assert!(
                n <= en * 2 + 4,
                "{lang:?} {:?} is {n} characters against {en} in English",
                button(lang)
            );
        }
    }
}
