use std::fmt;

/// Detected or scanned filesystem type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileSystemKind {
    Ntfs,
    ExFat,
    Fat32,
    /// ext2, ext3 and ext4 (told apart by feature flags only for display).
    Ext4,
    /// HFS+ and HFSX (Mac OS Extended).
    HfsPlus,
    /// APFS container (all its volumes).
    Apfs,
    /// ReFS 3.x.
    ReFs,
    RawCarved,
    Unknown,
}

impl FileSystemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ntfs => "NTFS",
            Self::ExFat => "exFAT",
            Self::Fat32 => "FAT32",
            Self::Ext4 => "ext2/3/4",
            Self::HfsPlus => "HFS+",
            Self::Apfs => "APFS",
            Self::ReFs => "ReFS",
            Self::RawCarved => "RAW",
            Self::Unknown => "Unknown",
        }
    }

    pub fn label(self, tr: bool) -> &'static str {
        match self {
            Self::Unknown if tr => "Bilinmiyor",
            _ => self.as_str(),
        }
    }
}

/// Hardware bus type for storage devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BusKind {
    Nvme,
    Sata,
    Usb,
    SdMmc,
    Virtual,
    ImageFile,
    Other,
}

impl BusKind {
    pub fn label(self, tr: bool) -> &'static str {
        match self {
            Self::Nvme => "NVMe SSD",
            Self::Sata => "SATA",
            Self::Usb => "USB",
            Self::SdMmc => {
                if tr {
                    "SD / Hafıza Kartı"
                } else {
                    "SD / Memory Card"
                }
            }
            Self::Virtual => {
                if tr {
                    "Sanal Disk"
                } else {
                    "Virtual"
                }
            }
            Self::ImageFile => {
                if tr {
                    "Disk İmajı"
                } else {
                    "Disk Image"
                }
            }
            Self::Other => "Disk",
        }
    }
}

/// Information about a scannable volume, physical disk partition, or disk image.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub id: String,
    pub display_name: String,
    pub mount_point: Option<String>,
    pub volume_label: String,
    pub fs_kind: FileSystemKind,
    pub bus_kind: BusKind,
    pub is_removable: bool,
    pub is_physical_partition: bool,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub sector_size: u32,
    pub base_offset: u64,
    pub part_length: u64,
    pub raw_device_path: String,
    pub physical_disk_number: Option<u32>,
}

/// Scan strategy requested by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    QuickTree,
    DeepCarve,
    Combined,
}

/// Estimated recoverability health of a deleted entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileHealth {
    Intact,
    Resident,
    ZeroByte,
    LikelyTrimmedZero,
    PartialOrCorrupted,
    /// Some of the deleted file's clusters now belong to another file, so its
    /// content has been (at least partly) replaced.
    Overwritten,
    /// Not deleted: a live file of a lost, damaged or RAW partition that the
    /// system can no longer open. Its data is where the file system says.
    Existing,
    /// Only the name, size and date are left (found in a folder index); the
    /// file's record and data now belong to other files. Not recoverable.
    NameOnly,
}

impl FileHealth {
    pub fn label(self, tr: bool) -> &'static str {
        match self {
            Self::Intact => {
                if tr {
                    "Sağlam"
                } else {
                    "Intact"
                }
            }
            Self::Resident => {
                if tr {
                    "Yerleşik (MFT)"
                } else {
                    "Resident (MFT)"
                }
            }
            Self::ZeroByte => {
                if tr {
                    "0 Bayt"
                } else {
                    "0 Bytes"
                }
            }
            Self::LikelyTrimmedZero => {
                if tr {
                    "TRIM (Boş)"
                } else {
                    "TRIM (Zeroed)"
                }
            }
            Self::PartialOrCorrupted => {
                if tr {
                    "Kısmi / Riskli"
                } else {
                    "Partial / Risky"
                }
            }
            Self::Overwritten => {
                if tr {
                    "Üzerine Yazılmış"
                } else {
                    "Overwritten"
                }
            }
            Self::Existing => {
                if tr {
                    "Mevcut (Silinmemiş)"
                } else {
                    "Existing (Not Deleted)"
                }
            }
            Self::NameOnly => {
                if tr {
                    "Yalnızca Ad"
                } else {
                    "Name Only"
                }
            }
        }
    }
}

/// High-level file category for fast filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileCategory {
    All,
    Images,
    Documents,
    VideosAudio,
    Archives,
    CodeConfig,
    Other,
}

impl FileCategory {
    pub fn from_ext(ext: &str) -> Self {
        match ext {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tif" | "tiff"
            | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "heic" | "heif" | "avif" | "psd"
            | "psb" => Self::Images,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "rtf" | "md"
            | "csv" | "odt" | "ods" | "odp" | "epub" | "msg" => Self::Documents,
            "mp4" | "mov" | "mkv" | "avi" | "wmv" | "webm" | "flv" | "mp3" | "wav" | "flac"
            | "ogg" | "oga" | "ogv" | "opus" | "wma" | "mid" | "midi" | "m4a" | "aac" | "3gp" => {
                Self::VideosAudio
            }
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "iso" | "vhdx" | "apk" => {
                Self::Archives
            }
            "json" | "yaml" | "yml" | "toml" | "xml" | "ini" | "cfg" | "conf" | "rs" | "py"
            | "js" | "ts" | "tsx" | "jsx" | "cs" | "cpp" | "c" | "h" | "java" | "gd" | "html"
            | "css" | "sql" | "db" | "sqlite" | "sh" | "php" => Self::CodeConfig,
            _ => Self::Other,
        }
    }

    pub fn label(self, tr: bool) -> &'static str {
        match self {
            Self::All => {
                if tr {
                    "Tümü"
                } else {
                    "All"
                }
            }
            Self::Images => {
                if tr {
                    "Fotoğraf"
                } else {
                    "Photos"
                }
            }
            Self::Documents => {
                if tr {
                    "Belgeler"
                } else {
                    "Docs"
                }
            }
            Self::VideosAudio => {
                if tr {
                    "Video / Ses"
                } else {
                    "Video / Audio"
                }
            }
            Self::Archives => {
                if tr {
                    "Arşiv"
                } else {
                    "Archives"
                }
            }
            Self::CodeConfig => {
                if tr {
                    "Kod / Ayar"
                } else {
                    "Code / Cfg"
                }
            }
            Self::Other => {
                if tr {
                    "Diğer"
                } else {
                    "Other"
                }
            }
        }
    }
}

impl FileCategory {
    /// Categories a deep scan can be limited to (everything except `All`).
    pub const CARVABLE: [FileCategory; 6] = [
        Self::Images,
        Self::Documents,
        Self::VideosAudio,
        Self::Archives,
        Self::CodeConfig,
        Self::Other,
    ];
}

/// Extra choices for a scan beyond its [`ScanMode`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanOptions {
    /// Also list files that are not deleted. Meant for lost / damaged / RAW
    /// partitions, whose files are intact but unreachable. Lost partitions and
    /// volumes read through a backup boot sector turn this on by themselves.
    pub include_existing: bool,
    /// Deep scan only looks for these kinds of files; `None` = all of them.
    pub carve_categories: Option<Vec<FileCategory>>,
    /// Deep scan skips space the file system says is in use (live files),
    /// like PhotoRec's "Free" mode. Ignored when the allocation can't be read.
    pub free_space_only: bool,
    /// NTFS / ext4: also list names left in folder indexes whose data is gone.
    pub index_names: bool,
    /// Also read the whole volume for file records left from before a format.
    pub old_records: bool,
}

impl ScanOptions {
    /// Whether the deep scan should look for files with this extension.
    pub fn carves_ext(&self, ext: &str) -> bool {
        self.carve_categories
            .as_ref()
            .is_none_or(|cats| cats.contains(&FileCategory::from_ext(ext)))
    }
}

/// How the bytes of a recoverable entry are stored on the underlying block device.
#[derive(Debug, Clone)]
pub enum FilePayload {
    Empty,
    Inline(Vec<u8>),
    /// Non-resident extents: `(optional byte offset relative to volume, length in units)`.
    /// `None` offset represents a sparse zeroed run.
    Extents {
        runs: Vec<(Option<u64>, u64)>,
        unit_bytes: u64,
        file_size: u64,
        compressed: bool,
        compression_unit_bytes: u64,
    },
}

/// Where on the device an entry was found; shown in the "Source" column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum EntrySource {
    #[default]
    None,
    /// NTFS `$MFT` record number.
    Mft(u64),
    /// First cluster of an exFAT / FAT32 directory entry.
    ExFat(u32),
    Fat32(u32),
    /// Byte offset of a signature found by the deep scan.
    Carved(u64),
    /// Leftover entry in a folder index; the number is the MFT record it
    /// pointed to (0 = the reference was zeroed, the record is unknown).
    Index(u64),
    /// A deletion noted in `$UsnJrnl`; the number is the file's MFT record.
    Usn(u64),
    /// A folder entry still in `$LogFile`; the number is the file's MFT record.
    LogFile(u64),
    /// ext2/3/4 inode number (0 = a deleted name whose inode number was cleared).
    Ext4Inode(u32),
    /// ext2/3/4 inode rebuilt from an older copy kept in the journal.
    Ext4Journal(u32),
    /// HFS+ catalog node id of a file.
    Hfs(u32),
    /// APFS inode number.
    Apfs(u64),
    /// Object id of the ReFS folder that listed the file.
    Refs(u64),
}

impl fmt::Display for EntrySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::None => Ok(()),
            Self::Mft(n) => write!(f, "MFT #{}", n),
            Self::ExFat(c) => write!(f, "exFAT clus #{}", c),
            Self::Fat32(c) => write!(f, "FAT32 clus #{}", c),
            Self::Carved(off) => write!(f, "Carved @ 0x{:X}", off),
            Self::Index(0) => write!(f, "Index"),
            Self::Index(n) => write!(f, "Index -> MFT #{}", n),
            Self::Usn(n) => write!(f, "USN journal -> MFT #{}", n),
            Self::LogFile(n) => write!(f, "$LogFile -> MFT #{}", n),
            Self::Ext4Inode(0) => write!(f, "ext4 dir entry"),
            Self::Ext4Inode(n) => write!(f, "ext4 inode #{}", n),
            Self::Ext4Journal(n) => write!(f, "ext4 journal inode #{}", n),
            Self::Hfs(n) => write!(f, "HFS+ file #{}", n),
            Self::Apfs(n) => write!(f, "APFS inode #{}", n),
            Self::Refs(n) => write!(f, "ReFS folder #{}", n),
        }
    }
}

impl EntrySource {
    /// Reads back the [`Display`](fmt::Display) form (saved scans store it).
    pub fn parse(s: &str) -> Self {
        let num = |rest: &str| rest.trim().parse::<u64>().ok();
        if let Some(n) = s.strip_prefix("USN journal -> MFT #").and_then(num) {
            return Self::Usn(n);
        }
        if let Some(n) = s.strip_prefix("$LogFile -> MFT #").and_then(num) {
            return Self::LogFile(n);
        }
        if let Some(n) = s.strip_prefix("MFT #").and_then(num) {
            Self::Mft(n)
        } else if let Some(n) = s.strip_prefix("Index -> MFT #").and_then(num) {
            Self::Index(n)
        } else if s == "Index" {
            Self::Index(0)
        } else if s == "ext4 dir entry" {
            Self::Ext4Inode(0)
        } else if let Some(n) = s.strip_prefix("ext4 inode #").and_then(num) {
            Self::Ext4Inode(n as u32)
        } else if let Some(n) = s.strip_prefix("ext4 journal inode #").and_then(num) {
            Self::Ext4Journal(n as u32)
        } else if let Some(n) = s.strip_prefix("HFS+ file #").and_then(num) {
            Self::Hfs(n as u32)
        } else if let Some(n) = s.strip_prefix("APFS inode #").and_then(num) {
            Self::Apfs(n)
        } else if let Some(n) = s.strip_prefix("ReFS folder #").and_then(num) {
            Self::Refs(n)
        } else if let Some(c) = s.strip_prefix("exFAT clus #").and_then(num) {
            Self::ExFat(c as u32)
        } else if let Some(c) = s.strip_prefix("FAT32 clus #").and_then(num) {
            Self::Fat32(c as u32)
        } else if let Some(off) = s
            .strip_prefix("Carved @ 0x")
            .and_then(|h| u64::from_str_radix(h.trim(), 16).ok())
        {
            Self::Carved(off)
        } else {
            Self::None
        }
    }
}

/// A single recoverable file discovered during scanning.
///
/// Scans of system drives produce millions of these, so only the full path is
/// stored; the name and folder are slices of it (`folder/name`).
#[derive(Debug, Clone)]
pub struct RecoveredEntry {
    pub id: u64,
    /// `folder/sub/name.ext`, `/`-separated, no leading slash.
    pub rel_path: String,
    pub ext: String,
    pub size: u64,
    pub modified_unix: i64,
    pub fs_kind: FileSystemKind,
    pub health: FileHealth,
    pub category: FileCategory,
    pub source: EntrySource,
    pub payload: FilePayload,
}

impl RecoveredEntry {
    /// File name: the last component of `rel_path`.
    pub fn name(&self) -> &str {
        self.rel_path
            .rsplit_once('/')
            .map_or(self.rel_path.as_str(), |(_, n)| n)
    }

    /// Folder part of `rel_path`; empty for a file at the root.
    pub fn folder_path(&self) -> &str {
        self.rel_path.rsplit_once('/').map_or("", |(f, _)| f)
    }

    /// Whether the file lies in `folder` or below it, ignoring ASCII case.
    pub fn is_in_folder(&self, folder: &str) -> bool {
        let (path, n) = (self.folder_path().as_bytes(), folder.len());
        folder.is_empty()
            || path.len() >= n
                && path[..n].eq_ignore_ascii_case(folder.as_bytes())
                && (path.len() == n || path[n] == b'/')
    }

    /// Case-insensitive (ASCII) substring test on the path, without allocating:
    /// the search box runs it over millions of entries per keystroke.
    /// `needle_lower` must already be ASCII lower-case.
    pub fn path_contains(&self, needle_lower: &str) -> bool {
        contains_ignore_ascii_case(&self.rel_path, needle_lower)
    }
}

/// `hay` contains `needle_lower` (ASCII lower-case), ignoring ASCII case.
pub fn contains_ignore_ascii_case(hay: &str, needle_lower: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle_lower.as_bytes());
    if n.is_empty() {
        return true;
    }
    h.len() >= n.len()
        && h.windows(n.len())
            .any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

/// Live progress update emitted by background scan or recovery threads.
#[derive(Debug, Clone)]
pub enum ScanEvent {
    Progress {
        stage: String,
        fraction: f32,
        found_count: usize,
        detail: String,
    },
    Finished {
        entries: Vec<RecoveredEntry>,
        elapsed_secs: f64,
        warnings: Vec<String>,
    },
    Failed(String),
}

/// Recovery extraction progress / completion events.
#[derive(Debug, Clone)]
pub enum RecoverEvent {
    Progress {
        done_files: usize,
        total_files: usize,
        bytes_written: u64,
        current_file: String,
    },
    Finished(RecoverSummary),
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct RecoverSummary {
    pub recovered_intact: usize,
    /// Written, but the device returned fewer bytes than the file size.
    pub recovered_partial: usize,
    /// Written, but the file system had already given its space to another
    /// file, so the content is probably someone else's.
    pub recovered_overwritten: usize,
    pub recovered_zero_size: usize,
    pub separated_trimmed: usize,
    pub skipped_errors: usize,
    /// With verification on: files that opened and passed every check...
    pub verified_ok: usize,
    /// ...and files that are damaged inside although fully written.
    pub verified_bad: usize,
    /// CSV listing every file's outcome, written into the destination folder.
    pub report_path: Option<String>,
    pub bytes_written: u64,
    pub dest_dir: String,
    pub elapsed_secs: f64,
}

/// Splits Unix seconds into (year, month, day, hour, minute, second), UTC.
/// Howard Hinnant's civil-from-days algorithm; no date crate needed.
pub fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// Seconds for an offset written `+0330` or `-0800`.
#[cfg_attr(windows, allow(dead_code))]
fn parse_utc_offset(s: &str) -> Option<i64> {
    let sign = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let n: i64 = s.get(1..5).filter(|_| s.len() == 5)?.parse().ok()?;
    Some(sign * (n / 100 * 3600 + n % 100 * 60))
}

/// Seconds to add to UTC to get the machine's local time (current offset).
pub fn local_utc_offset_secs() -> i64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let ft = (now + 11_644_473_600) * 10_000_000;
        let utc = FILETIME {
            dwLowDateTime: ft as u32,
            dwHighDateTime: (ft >> 32) as u32,
        };
        let mut local = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        if unsafe { FileTimeToLocalFileTime(&utc, &mut local) } != 0 {
            let l = ((local.dwHighDateTime as u64) << 32) | local.dwLowDateTime as u64;
            return (l as i64 - ft as i64) / 10_000_000;
        }
        0
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("date").arg("+%z").output();
        out.ok()
            .and_then(|o| parse_utc_offset(String::from_utf8_lossy(&o.stdout).trim()))
            .unwrap_or(0)
    }
}

/// `YYYY-MM-DD HH:MM` for a Unix timestamp shifted by `offset_secs`; empty when unknown.
pub fn format_date(unix: i64, offset_secs: i64) -> String {
    if unix <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, _) = civil_from_unix(unix + offset_secs);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, mo, d, h, mi)
}

/// Format byte sizes cleanly for display.
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

impl fmt::Display for FileSystemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod entry_source_tests {
    use super::*;

    #[test]
    fn index_with_an_unknown_record_does_not_claim_mft_0() {
        assert_eq!(EntrySource::Index(0).to_string(), "Index");
        assert_eq!(EntrySource::Index(42).to_string(), "Index -> MFT #42");
    }

    #[test]
    fn index_sources_parse_new_and_old_forms() {
        assert_eq!(EntrySource::parse("Index"), EntrySource::Index(0));
        // Saved by older versions.
        assert_eq!(EntrySource::parse("Index -> MFT #0"), EntrySource::Index(0));
        assert_eq!(
            EntrySource::parse("Index -> MFT #42"),
            EntrySource::Index(42)
        );
        for s in [
            EntrySource::Index(0),
            EntrySource::Index(7),
            EntrySource::Mft(3),
            EntrySource::Ext4Inode(0),
            EntrySource::Ext4Inode(12),
            EntrySource::Ext4Journal(4_000_000_000),
            EntrySource::Hfs(16),
            EntrySource::Apfs(1 << 40),
            EntrySource::Refs(0x701),
        ] {
            assert_eq!(EntrySource::parse(&s.to_string()), s);
        }
    }
}

#[cfg(test)]
mod date_tests {
    use super::*;

    #[test]
    fn civil_from_unix_matches_known_dates() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_unix(1_700_000_000), (2023, 11, 14, 22, 13, 20));
        assert_eq!(civil_from_unix(951_782_400), (2000, 2, 29, 0, 0, 0)); // leap day
    }

    #[test]
    fn format_date_applies_offset_and_hides_unknown() {
        assert_eq!(format_date(1_700_000_000, 3 * 3600), "2023-11-15 01:13");
        assert_eq!(format_date(0, 0), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_offsets_are_read() {
        assert_eq!(parse_utc_offset("+0300"), Some(10_800));
        assert_eq!(parse_utc_offset("-0330"), Some(-12_600));
        assert_eq!(parse_utc_offset("+0000"), Some(0));
        for s in ["", "+3", "0300", "+03000", "+0a00", "+03€"] {
            assert_eq!(parse_utc_offset(s), None, "{s}");
        }
    }

    #[test]
    fn a_folder_holds_its_own_files_only() {
        let mut e = RecoveredEntry {
            id: 1,
            rel_path: "Users/Me/Docs/a.txt".to_string(),
            ext: String::new(),
            size: 1,
            modified_unix: 0,
            fs_kind: FileSystemKind::Ntfs,
            health: FileHealth::Intact,
            category: FileCategory::Other,
            source: Default::default(),
            payload: FilePayload::Empty,
        };
        for (folder, inside) in [
            ("", true),
            ("users/me", true),
            ("Users/Me/Docs", true),
            ("Users/M", false),
            ("Me", false),
            ("Users/Me/Docs/a.txt", false),
        ] {
            assert_eq!(e.is_in_folder(folder), inside, "{folder}");
        }
        e.rel_path = "a.txt".to_string();
        assert!(e.is_in_folder("") && !e.is_in_folder("a.txt"));
    }
}
