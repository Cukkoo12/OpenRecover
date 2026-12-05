pub mod carver;
pub mod device;
pub mod ext4;
pub mod fat;
pub mod freespace;
pub mod imaging;
pub mod linux;
pub mod lost_partitions;
pub mod ntfs;
pub mod ptbackup;
pub mod recover;
pub mod recycle;
pub mod session;
pub mod shadow;
pub mod types;
pub mod verify;

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use device::{detect_filesystem, open_device_reader};
use types::{DeviceInfo, FileSystemKind, RecoveredEntry, ScanEvent, ScanMode, ScanOptions};

/// Tree node representing a folder in the scanned results for fast UI folder browsing.
#[derive(Debug, Clone)]
pub struct FolderNode {
    pub name: String,
    pub path: String,
    pub file_indices: Vec<usize>,
    pub children: BTreeMap<String, FolderNode>,
    pub total_files: usize,
    pub total_bytes: u64,
}

impl FolderNode {
    pub fn new(name: String, path: String) -> Self {
        Self {
            name,
            path,
            file_indices: Vec::new(),
            children: BTreeMap::new(),
            total_files: 0,
            total_bytes: 0,
        }
    }

    pub fn build(entries: &[RecoveredEntry]) -> Self {
        let mut root = Self::new("Root".to_string(), String::new());
        for (idx, e) in entries.iter().enumerate() {
            if e.folder_path().is_empty() {
                root.file_indices.push(idx);
                root.total_files += 1;
                root.total_bytes += e.size;
                continue;
            }
            let mut cur = &mut root;
            cur.total_files += 1;
            cur.total_bytes += e.size;

            let mut acc = String::new();
            for part in e.folder_path().split('/').filter(|p| !p.is_empty()) {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                let next_path = acc.clone();
                cur = cur
                    .children
                    .entry(part.to_string())
                    .or_insert_with(|| FolderNode::new(part.to_string(), next_path));
                cur.total_files += 1;
                cur.total_bytes += e.size;
            }
            cur.file_indices.push(idx);
        }
        root
    }

    /// Collect all file indices under this folder and all its subfolders.
    pub fn collect_all_indices(&self, out: &mut Vec<usize>) {
        out.extend_from_slice(&self.file_indices);
        for child in self.children.values() {
            child.collect_all_indices(out);
        }
    }
}

/// Lowers the calling thread below normal priority. Scans and recoveries run
/// for minutes at full speed on every core; without this a game or video in
/// the foreground stutters and audio crackles while they run.
pub fn background_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: the pseudo-handle of the current thread is always valid.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

/// Run the selected scan mode (`QuickTree`, `DeepCarve`, or `Combined`) against a device/image.
pub fn run_scan(
    device: &DeviceInfo,
    mode: ScanMode,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> ScanEvent {
    run_scan_with(device, mode, &ScanOptions::default(), cancel, progress_cb)
}

type FsScanResult = std::io::Result<(Vec<RecoveredEntry>, Vec<String>)>;

/// File-system scan of one volume, or `None` for a kind without a scanner.
fn scan_filesystem(
    dev: &Arc<dyn device::BlockDevice>,
    kind: FileSystemKind,
    include_existing: bool,
    index_names: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> Option<FsScanResult> {
    Some(match kind {
        FileSystemKind::Ntfs => {
            ntfs::scan_ntfs_full(dev, include_existing, index_names, cancel, progress_cb)
        }
        FileSystemKind::ExFat => fat::scan_exfat_ex(dev, include_existing, cancel, progress_cb),
        FileSystemKind::Fat32 => fat::scan_fat32_ex(dev, include_existing, cancel, progress_cb),
        FileSystemKind::Ext4 => {
            ext4::scan_ext4(dev, include_existing, index_names, cancel, progress_cb)
        }
        _ => return None,
    })
}

/// Adds a file-system scan's entries and warnings, or its error as a warning.
fn push_result(
    res: FsScanResult,
    label: &str,
    all: &mut Vec<RecoveredEntry>,
    warnings: &mut Vec<String>,
) {
    match res {
        Ok((mut e, mut w)) => {
            all.append(&mut e);
            warnings.append(&mut w);
        }
        Err(e) => warnings.push(format!("{} scan note: {}", label, e)),
    }
}

/// [`run_scan`] with [`ScanOptions`]: list existing files too, limit the deep
/// scan to some file categories.
pub fn run_scan_with(
    device: &DeviceInfo,
    mode: ScanMode,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> ScanEvent {
    background_priority();
    let started = Instant::now();
    let dev = match open_device_reader(device) {
        Ok(d) => d,
        Err(e) => return ScanEvent::Failed(e.to_string()),
    };

    let fs_kind = if device.fs_kind != FileSystemKind::Unknown {
        device.fs_kind
    } else {
        detect_filesystem(dev.as_ref())
    };
    // A partition found by the lost-partition search is not in any partition
    // table, so Windows cannot open it: its live files are what the user is after.
    // A shadow copy is read like a lost partition: everything in it, then cut
    // down to what changed since (below).
    let shadow_root = shadow::origin_root(device);
    let include_existing =
        opts.include_existing || device.id.starts_with("lost:") || shadow_root.is_some();

    let mut all_entries: Vec<RecoveredEntry> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    if matches!(mode, ScanMode::QuickTree | ScanMode::Combined) {
        if let Some(res) = scan_filesystem(
            &dev,
            fs_kind,
            include_existing,
            opts.index_names,
            cancel,
            progress_cb,
        ) {
            push_result(res, fs_kind.as_str(), &mut all_entries, &mut warnings);
        } else {
            // A raw disk (PhysicalDrive / whole-disk image): scan every partition in
            // its table, in Quick and Combined mode alike.
            let parts = device::parse_partitions(dev.as_ref());
            let backup_kind = if parts.is_empty() {
                // No table and no readable boot sector: a single volume whose first
                // sector is damaged may still have its backup boot sector.
                device::detect_filesystem_from_backup(dev.as_ref())
            } else {
                FileSystemKind::Unknown
            };
            if let Some(res) = scan_filesystem(
                &dev,
                backup_kind,
                true,
                opts.index_names,
                cancel,
                progress_cb,
            ) {
                push_result(res, backup_kind.as_str(), &mut all_entries, &mut warnings);
            } else if parts.is_empty() && mode == ScanMode::QuickTree {
                warnings.push(
                    "Unknown/RAW filesystem: try Find Lost Partitions, or Deep Carving to recover by file signatures."
                        .to_string(),
                );
            }
            for part in parts {
                let slice: Arc<dyn device::BlockDevice> = Arc::new(device::SliceBlockDevice::new(
                    Arc::clone(&dev),
                    part.offset_bytes,
                    part.size_bytes,
                ));
                let Some(res) = scan_filesystem(
                    &slice,
                    part.fs_kind,
                    include_existing,
                    opts.index_names,
                    cancel,
                    progress_cb,
                ) else {
                    continue;
                };
                let label = format!("Partition {} ({})", part.index, part.fs_kind);
                let res = res.map(|(mut e, w)| {
                    // Extents are partition-relative; make them disk-relative.
                    shift_extents_by(&mut e, part.offset_bytes);
                    renumber_after(&all_entries, &mut e);
                    (e, w)
                });
                push_result(res, &label, &mut all_entries, &mut warnings);
            }
        }
    }

    if let (Some(root), false) = (shadow_root, opts.include_existing) {
        progress_cb(ScanEvent::Progress {
            stage: "Comparing".to_string(),
            fraction: 1.0,
            found_count: all_entries.len(),
            detail: format!("with {}", root),
        });
        let same = shadow::keep_changed_since(&mut all_entries, std::path::Path::new(root));
        if same > 0 {
            warnings.push(format!(
                "Shadow copy: {} files hidden (same as on {} today, deleted before the snapshot, Windows/program files, caches, logs); tick \"Also list files that are not deleted\" to see all.",
                same, root
            ));
        }
    }

    // Emptied Recycle Bin: "$RAB12CD.jpg" -> "_RecycleBin/C/Users/.../holiday.jpg".
    recycle::restore_recycle_bin_names(dev.as_ref(), &mut all_entries);

    if matches!(mode, ScanMode::DeepCarve | ScanMode::Combined) {
        let alloc = if opts.free_space_only {
            let map = freespace::AllocMap::build(&dev, fs_kind);
            if map.is_none() {
                warnings.push(
                    "Free space map unavailable (unknown or damaged file system); scanned the whole device."
                        .to_string(),
                );
            }
            map
        } else {
            None
        };
        match carver::scan_carve_masked(&dev, opts, alloc.as_ref(), cancel, progress_cb) {
            Ok((mut e, mut w)) => {
                let dropped = drop_carved_duplicates(&all_entries, &mut e);
                if dropped > 0 {
                    warnings.push(format!(
                        "Carved duplicates hidden: {} (already found by name)",
                        dropped
                    ));
                }
                all_entries.append(&mut e);
                warnings.append(&mut w);
            }
            Err(e) => warnings.push(format!("Carving note: {}", e)),
        }
    }

    let unreadable = dev.unreadable_sectors();
    if unreadable > 0 {
        warnings.push(format!(
            "Unreadable sectors skipped: {} (read as zeros)",
            unreadable
        ));
    }

    ScanEvent::Finished {
        entries: all_entries,
        elapsed_secs: started.elapsed().as_secs_f64(),
        warnings,
    }
}

/// Absolute byte offset where an entry's data starts on the scanned device.
fn data_start(e: &RecoveredEntry) -> Option<u64> {
    match &e.payload {
        types::FilePayload::Extents {
            runs, unit_bytes, ..
        } => runs
            .iter()
            .find_map(|(lcn, _)| lcn.map(|l| l.saturating_mul(*unit_bytes))),
        _ => None,
    }
}

/// In combined mode the carver re-finds files the file-system scan already
/// listed with their real names. Drops those carved copies (same start offset)
/// and renumbers the rest so names stay `carved_000001`, `carved_000002`, ...
/// Copies at the spot of an overwritten file are kept: that data is the newer file.
fn drop_carved_duplicates(named: &[RecoveredEntry], carved: &mut Vec<RecoveredEntry>) -> usize {
    let known: std::collections::HashSet<u64> = named
        .iter()
        .filter(|e| e.health != types::FileHealth::Overwritten)
        .filter_map(data_start)
        .collect();
    if known.is_empty() {
        return 0;
    }
    let before = carved.len();
    carved.retain(|e| data_start(e).is_none_or(|off| !known.contains(&off)));

    for (i, e) in carved.iter_mut().enumerate() {
        let name = carver::carved_name(i + 1, carver::carved_tail(e.name()));
        e.rel_path = format!("{}/{}", e.folder_path(), name);
    }
    carver::name_rar_sets(carved);
    before - carved.len()
}

/// Each partition's scan numbers its entries from scratch; keep ids unique
/// across partitions so selection, previews and file-name suffixes don't collide.
fn renumber_after(existing: &[RecoveredEntry], new: &mut [RecoveredEntry]) {
    let Some(max_id) = existing.iter().map(|e| e.id).max() else {
        return;
    };
    let min_new = new.iter().map(|e| e.id).min().unwrap_or(0);
    if min_new > max_id {
        return;
    }
    let delta = max_id + 1 - min_new;
    for e in new {
        e.id += delta;
    }
}

fn shift_extents_by(entries: &mut [RecoveredEntry], base_offset: u64) {
    if base_offset == 0 {
        return;
    }
    for e in entries {
        if let types::FilePayload::Extents {
            ref mut runs,
            unit_bytes,
            file_size,
            compressed,
            compression_unit_bytes,
        } = e.payload
        {
            if unit_bytes > 1 && base_offset.is_multiple_of(unit_bytes) {
                let delta_units = base_offset / unit_bytes;
                for (lcn_opt, _) in runs.iter_mut() {
                    if let Some(lcn) = lcn_opt {
                        *lcn = lcn.saturating_add(delta_units);
                    }
                }
            } else {
                // Partition not cluster-aligned: switch to byte units. Compressed streams
                // work in any unit, so their compression unit just becomes bytes too.
                let mut byte_runs = Vec::with_capacity(runs.len());
                for &(lcn_opt, cnt) in runs.iter() {
                    let b_off = lcn_opt.map(|l| base_offset + l * unit_bytes);
                    byte_runs.push((b_off, cnt * unit_bytes));
                }
                e.payload = types::FilePayload::Extents {
                    runs: byte_runs,
                    unit_bytes: 1,
                    file_size,
                    compressed,
                    compression_unit_bytes,
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{FileCategory, FileHealth, FilePayload};

    fn at(name: &str, folder: &str, start: u64, unit: u64, health: FileHealth) -> RecoveredEntry {
        let rel = format!("{}/{}", folder, name);
        RecoveredEntry {
            id: start,
            rel_path: rel,
            ext: name.rsplit('.').next().unwrap().into(),
            size: 100,
            modified_unix: 0,
            fs_kind: FileSystemKind::Ntfs,
            health,
            category: FileCategory::Images,
            source: Default::default(),
            payload: FilePayload::Extents {
                runs: vec![(Some(start / unit), 1)],
                unit_bytes: unit,
                file_size: 100,
                compressed: false,
                compression_unit_bytes: 0,
            },
        }
    }

    #[test]
    fn carved_copies_of_named_files_are_dropped_and_renumbered() {
        let named = vec![
            at("holiday.jpg", "Photos", 40_960, 4096, FileHealth::Intact),
            at("old.jpg", "Photos", 122_880, 4096, FileHealth::Overwritten),
        ];
        let mut carved = vec![
            at(
                "carved_000001.jpg",
                "_DeepCarve/JPG",
                40_960,
                1,
                FileHealth::Intact,
            ), // dup
            at(
                "carved_000002.jpg",
                "_DeepCarve/JPG",
                81_920,
                1,
                FileHealth::Intact,
            ), // new
            at(
                "carved_000003.jpg",
                "_DeepCarve/JPG",
                122_880,
                1,
                FileHealth::Intact,
            ), // newer data
        ];

        assert_eq!(drop_carved_duplicates(&named, &mut carved), 1);
        let names: Vec<_> = carved.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            names,
            [
                "_DeepCarve/JPG/carved_000001.jpg",
                "_DeepCarve/JPG/carved_000002.jpg"
            ]
        );
        assert_eq!(data_start(&carved[0]), Some(81_920));
    }
}
