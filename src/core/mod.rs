pub mod carver;
pub mod device;
pub mod fat;
pub mod imaging;
pub mod lost_partitions;
pub mod ntfs;
pub mod recover;
pub mod recycle;
pub mod session;
pub mod types;

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use device::{detect_filesystem, open_device_reader};
use types::{DeviceInfo, FileSystemKind, RecoveredEntry, ScanEvent, ScanMode};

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
            if e.folder_path.is_empty() {
                root.file_indices.push(idx);
                root.total_files += 1;
                root.total_bytes += e.size;
                continue;
            }
            let mut cur = &mut root;
            cur.total_files += 1;
            cur.total_bytes += e.size;

            let mut acc = String::new();
            for part in e.folder_path.split('/').filter(|p| !p.is_empty()) {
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

/// Run the selected scan mode (`QuickTree`, `DeepCarve`, or `Combined`) against a device/image.
pub fn run_scan(
    device: &DeviceInfo,
    mode: ScanMode,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> ScanEvent {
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

    let mut all_entries: Vec<RecoveredEntry> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    if matches!(mode, ScanMode::QuickTree | ScanMode::Combined) {
        match fs_kind {
            FileSystemKind::Ntfs => match ntfs::scan_ntfs(&dev, cancel, progress_cb) {
                Ok((mut e, mut w)) => {
                    all_entries.append(&mut e);
                    warnings.append(&mut w);
                }
                Err(e) => warnings.push(format!("NTFS scan note: {}", e)),
            },
            FileSystemKind::ExFat => match fat::scan_exfat(&dev, cancel, progress_cb) {
                Ok((mut e, mut w)) => {
                    all_entries.append(&mut e);
                    warnings.append(&mut w);
                }
                Err(e) => warnings.push(format!("exFAT scan note: {}", e)),
            },
            FileSystemKind::Fat32 => match fat::scan_fat32(&dev, cancel, progress_cb) {
                Ok((mut e, mut w)) => {
                    all_entries.append(&mut e);
                    warnings.append(&mut w);
                }
                Err(e) => warnings.push(format!("FAT32 scan note: {}", e)),
            },
            _ => {
                // A raw disk (PhysicalDrive / whole-disk image): scan every partition in
                // its table, in Quick and Combined mode alike.
                {
                    let parts = device::parse_partitions(dev.as_ref());
                    if parts.is_empty() && mode == ScanMode::QuickTree {
                        warnings.push(
                            "Unknown/RAW filesystem: run Deep Carving to recover by file signatures."
                                .to_string(),
                        );
                    } else {
                        for part in parts {
                            let slice: Arc<dyn device::BlockDevice> =
                                Arc::new(device::SliceBlockDevice::new(
                                    Arc::clone(&dev),
                                    part.offset_bytes,
                                    part.size_bytes,
                                ));
                            let res = match part.fs_kind {
                                FileSystemKind::Ntfs => {
                                    ntfs::scan_ntfs(&slice, cancel, progress_cb)
                                }
                                FileSystemKind::ExFat => {
                                    fat::scan_exfat(&slice, cancel, progress_cb)
                                }
                                FileSystemKind::Fat32 => {
                                    fat::scan_fat32(&slice, cancel, progress_cb)
                                }
                                _ => continue,
                            };
                            match res {
                                Ok((mut e, mut w)) => {
                                    // Extents are partition-relative; make them disk-relative.
                                    shift_extents_by(&mut e, part.offset_bytes);
                                    renumber_after(&all_entries, &mut e);
                                    all_entries.append(&mut e);
                                    warnings.append(&mut w);
                                }
                                Err(e) => warnings.push(format!(
                                    "Partition {} ({}) scan note: {}",
                                    part.index, part.fs_kind, e
                                )),
                            }
                        }
                    }
                }
            }
        }
    }

    // Emptied Recycle Bin: "$RAB12CD.jpg" -> "_RecycleBin/C/Users/.../holiday.jpg".
    recycle::restore_recycle_bin_names(dev.as_ref(), &mut all_entries);

    if matches!(mode, ScanMode::DeepCarve | ScanMode::Combined) {
        match carver::scan_carve(&dev, cancel, progress_cb) {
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
        let name = format!("carved_{:06}.{}", i + 1, e.ext);
        e.rel_path = format!("{}/{}", e.folder_path, name);
        e.rel_path_lower = e.rel_path.to_ascii_lowercase();
        e.name = name;
    }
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
            name: name.into(),
            rel_path_lower: rel.to_ascii_lowercase(),
            rel_path: rel,
            folder_path: folder.into(),
            ext: name.rsplit('.').next().unwrap().into(),
            size: 100,
            modified_unix: 0,
            fs_kind: FileSystemKind::Ntfs,
            health,
            category: FileCategory::Images,
            source_desc: String::new(),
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
