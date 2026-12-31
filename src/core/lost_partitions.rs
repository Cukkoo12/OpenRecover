//! Finds NTFS / FAT32 / exFAT partitions whose partition table entry is gone
//! (deleted, overwritten or a wiped MBR/GPT) by scanning for boot sectors.
//!
//! NTFS also keeps a copy of its boot sector in the partition's last sector, so
//! a partition whose start was overwritten can still be found from its end.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::device::BlockDevice;
use crate::core::types::{format_bytes, DeviceInfo, FileSystemKind};

const READ_BLOCK: usize = 4 * 1024 * 1024;
const SECTOR: u64 = 512;

/// A partition recovered from its boot sector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPartition {
    /// Byte offset of the partition start on the scanned device.
    pub offset: u64,
    /// Partition length in bytes (clamped to what the device holds).
    pub size: u64,
    pub fs_kind: FileSystemKind,
    /// Found through the NTFS backup boot sector at the partition's end.
    pub from_backup: bool,
}

/// Parsed boot sector: file system, partition length, and for NTFS the byte
/// offset of the MFT relative to the partition start.
struct Boot {
    kind: FileSystemKind,
    size: u64,
    mft_rel: Option<u64>,
    /// Bytes per sector: on disks with 4096-byte sectors, copies of the boot
    /// sector are that much further away.
    sector: u64,
}

fn parse_boot(sec: &[u8]) -> Option<Boot> {
    if sec.len() < 512 || sec[510..512] != [0x55, 0xAA] {
        return None;
    }
    let bps = u64::from(u16::from_le_bytes([sec[11], sec[12]]));
    let bps_ok = matches!(bps, 512 | 1024 | 2048 | 4096);

    if &sec[3..11] == b"NTFS    " {
        let spc_raw = sec[13];
        // 1..=128 directly, 0xE0..=0xFF means 2^(256 - n); other values are junk.
        let spc = match spc_raw {
            0..=128 => u64::from(spc_raw),
            0xE0..=0xFF => 1u64 << (256 - u32::from(spc_raw)),
            _ => 0,
        };
        let total = u64::from_le_bytes(sec[40..48].try_into().ok()?);
        let mft_lcn = u64::from_le_bytes(sec[48..56].try_into().ok()?);
        let mft_sector = mft_lcn.checked_mul(spc)?;
        if !bps_ok || spc == 0 || !spc.is_power_of_two() || total == 0 || mft_sector >= total {
            return None;
        }
        // The backup boot sector sits right after the last counted sector.
        return Some(Boot {
            kind: FileSystemKind::Ntfs,
            size: total.checked_add(1)?.checked_mul(bps)?,
            mft_rel: Some(mft_sector.checked_mul(bps)?),
            sector: bps,
        });
    }
    if &sec[3..11] == b"EXFAT   " {
        let shift = u32::from(sec[108]);
        let len = u64::from_le_bytes(sec[72..80].try_into().ok()?);
        if !(9..=12).contains(&shift) || len == 0 {
            return None;
        }
        return Some(Boot {
            kind: FileSystemKind::ExFat,
            size: len.checked_mul(1 << shift)?,
            mft_rel: None,
            sector: 1 << shift,
        });
    }
    if &sec[82..90] == b"FAT32   " {
        let spc = u64::from(sec[13]);
        let total = u64::from(u32::from_le_bytes(sec[32..36].try_into().ok()?));
        let fat_size = u32::from_le_bytes(sec[36..40].try_into().ok()?);
        if !bps_ok || spc == 0 || !spc.is_power_of_two() || total == 0 || fat_size == 0 {
            return None;
        }
        return Some(Boot {
            kind: FileSystemKind::Fat32,
            size: total * bps,
            mft_rel: None,
            sector: bps,
        });
    }
    None
}

/// Reads the boot sector at `offset` and describes the partition starting there.
pub fn probe_at(dev: &dyn BlockDevice, offset: u64) -> Option<FoundPartition> {
    let sec = dev.read_at(offset, SECTOR as usize).ok()?;
    let boot = parse_boot(&sec)?;
    Some(FoundPartition {
        offset,
        size: boot.size.min(dev.total_size().saturating_sub(offset)),
        fs_kind: boot.kind,
        from_backup: false,
    })
}

/// Turns search results into scan sources that read the parent device at the
/// found offsets (same raw path, shifted base offset, own length).
pub fn as_devices(parent: &DeviceInfo, found: &[FoundPartition], tr: bool) -> Vec<DeviceInfo> {
    if tr {
        as_devices_labeled(parent, found, "Bulunan bölüm", ", yedekten")
    } else {
        as_devices_labeled(parent, found, "Found partition", ", from backup")
    }
}

/// [`as_devices`] with the display name's wording given: `label` starts it and
/// `from_backup` is appended for partitions found through a backup boot sector.
pub fn as_devices_labeled(
    parent: &DeviceInfo,
    found: &[FoundPartition],
    label: &str,
    from_backup: &str,
) -> Vec<DeviceInfo> {
    found
        .iter()
        .map(|p| {
            let base = parent.base_offset + p.offset;
            let backup = if p.from_backup { from_backup } else { "" };
            DeviceInfo {
                id: format!("lost:{}:{}", parent.id, base),
                display_name: format!(
                    "{} @ {} ({}, {}{}) - {}",
                    label,
                    format_bytes(base),
                    p.fs_kind,
                    format_bytes(p.size),
                    backup,
                    parent.display_name
                ),
                mount_point: None,
                volume_label: String::new(),
                fs_kind: p.fs_kind,
                bus_kind: parent.bus_kind,
                is_removable: parent.is_removable,
                is_physical_partition: true,
                total_bytes: p.size,
                free_bytes: 0,
                sector_size: parent.sector_size,
                base_offset: base,
                part_length: p.size,
                raw_device_path: parent.raw_device_path.clone(),
                physical_disk_number: parent.physical_disk_number,
            }
        })
        .collect()
}

fn has_mft_at(dev: &dyn BlockDevice, offset: u64) -> bool {
    dev.read_at(offset, 4).is_ok_and(|b| b == b"FILE")
}

/// Scans `dev` front to back for boot sectors and returns the partitions they
/// describe, ordered by offset. `progress(fraction, found)` is called per block.
pub fn find_lost_partitions(
    dev: &dyn BlockDevice,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, usize),
) -> io::Result<Vec<FoundPartition>> {
    let total = dev.total_size();
    let mut found: Vec<FoundPartition> = Vec::new();
    let mut offset = 0u64;

    while offset < total && !cancel.load(Ordering::Relaxed) {
        let len = (READ_BLOCK as u64).min(total - offset) as usize;
        let buf = dev.read_at(offset, len)?;
        if buf.is_empty() {
            break;
        }
        for (i, sec) in buf.as_chunks::<512>().0.iter().enumerate() {
            let Some(boot) = parse_boot(sec) else {
                continue;
            };
            let at = offset + i as u64 * SECTOR;
            if let Some(p) = resolve(dev, at, &boot, &found) {
                found.push(p);
            }
        }
        offset += buf.len() as u64;
        progress(offset.min(total) as f32 / total.max(1) as f32, found.len());
    }

    found.sort_by_key(|p| p.offset);
    found.dedup_by_key(|p| p.offset);
    for p in &mut found {
        p.size = p.size.min(total.saturating_sub(p.offset));
    }
    Ok(found)
}

/// Turns a boot sector hit at `at` into a partition start, or `None` when it is
/// a backup copy of a partition already found.
fn resolve(
    dev: &dyn BlockDevice,
    at: u64,
    boot: &Boot,
    found: &[FoundPartition],
) -> Option<FoundPartition> {
    let seen = |start: u64| {
        found
            .iter()
            .any(|p| p.offset == start && p.fs_kind == boot.kind)
    };
    match boot.kind {
        FileSystemKind::Ntfs => {
            let mft_rel = boot.mft_rel?;
            let backup_start = (at + boot.sector).checked_sub(boot.size);
            if let Some(start) = backup_start {
                if seen(start) {
                    return None; // backup of a partition we already have
                }
            }
            // Primary if the MFT is where this boot sector says; otherwise try
            // reading it as the backup at the partition's end.
            if has_mft_at(dev, at.saturating_add(mft_rel)) {
                return Some(FoundPartition {
                    offset: at,
                    size: boot.size,
                    fs_kind: boot.kind,
                    from_backup: false,
                });
            }
            let start = backup_start?;
            has_mft_at(dev, start.saturating_add(mft_rel)).then_some(FoundPartition {
                offset: start,
                size: boot.size,
                fs_kind: boot.kind,
                from_backup: true,
            })
        }
        // FAT32 keeps a backup boot sector at sector 6, exFAT at sector 12.
        FileSystemKind::Fat32 if at >= 6 * boot.sector && seen(at - 6 * boot.sector) => None,
        FileSystemKind::ExFat if at >= 12 * boot.sector && seen(at - 12 * boot.sector) => None,
        _ => Some(FoundPartition {
            offset: at,
            size: boot.size,
            fs_kind: boot.kind,
            from_backup: false,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemDev(Vec<u8>);
    impl BlockDevice for MemDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let o = offset as usize;
            if o >= self.0.len() {
                return Ok(Vec::new());
            }
            Ok(self.0[o..(o + len).min(self.0.len())].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.0.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    const MIB: usize = 1024 * 1024;

    /// NTFS boot sector: 4 KiB clusters, `total` sectors, MFT at cluster 4.
    fn ntfs_boot(total: u64) -> [u8; 512] {
        let mut b = [0u8; 512];
        b[3..11].copy_from_slice(b"NTFS    ");
        b[11..13].copy_from_slice(&512u16.to_le_bytes());
        b[13] = 8;
        b[40..48].copy_from_slice(&total.to_le_bytes());
        b[48..56].copy_from_slice(&4u64.to_le_bytes());
        b[510] = 0x55;
        b[511] = 0xAA;
        b
    }

    /// NTFS volume at `start`: boot, MFT "FILE" at cluster 4, backup boot at end.
    fn put_ntfs(img: &mut [u8], start: usize, sectors: u64, wipe_primary: bool) {
        let boot = ntfs_boot(sectors);
        if !wipe_primary {
            img[start..start + 512].copy_from_slice(&boot);
        }
        img[start + 4 * 4096..start + 4 * 4096 + 4].copy_from_slice(b"FILE");
        let backup = start + sectors as usize * 512;
        img[backup..backup + 512].copy_from_slice(&boot);
    }

    fn put_fat32(img: &mut [u8], start: usize, sectors: u32) {
        let mut b = [0u8; 512];
        b[11..13].copy_from_slice(&512u16.to_le_bytes());
        b[13] = 8;
        b[32..36].copy_from_slice(&sectors.to_le_bytes());
        b[36..40].copy_from_slice(&16u32.to_le_bytes());
        b[82..90].copy_from_slice(b"FAT32   ");
        b[510] = 0x55;
        b[511] = 0xAA;
        img[start..start + 512].copy_from_slice(&b);
        img[start + 6 * 512..start + 7 * 512].copy_from_slice(&b); // backup
    }

    fn put_exfat(img: &mut [u8], start: usize, sectors: u64) {
        let mut b = [0u8; 512];
        b[3..11].copy_from_slice(b"EXFAT   ");
        b[72..80].copy_from_slice(&sectors.to_le_bytes());
        b[108] = 9;
        b[510] = 0x55;
        b[511] = 0xAA;
        img[start..start + 512].copy_from_slice(&b);
        img[start + 12 * 512..start + 13 * 512].copy_from_slice(&b); // backup
    }

    fn search(img: Vec<u8>) -> Vec<FoundPartition> {
        find_lost_partitions(&MemDev(img), &AtomicBool::new(false), &mut |_, _| {}).unwrap()
    }

    #[test]
    fn finds_each_partition_once_despite_backup_boot_sectors() {
        let mut img = vec![0u8; 16 * MIB];
        put_ntfs(&mut img, MIB, 4 * 2048 - 1, false); // 4 MiB incl. backup sector
        put_fat32(&mut img, 6 * MIB, 4 * 2048);
        put_exfat(&mut img, 11 * MIB, 2 * 2048);

        let found = search(img);
        let summary: Vec<_> = found
            .iter()
            .map(|p| (p.offset, p.fs_kind, p.size, p.from_backup))
            .collect();
        assert_eq!(
            summary,
            [
                (MIB as u64, FileSystemKind::Ntfs, 4 * MIB as u64, false),
                (6 * MIB as u64, FileSystemKind::Fat32, 4 * MIB as u64, false),
                (
                    11 * MIB as u64,
                    FileSystemKind::ExFat,
                    2 * MIB as u64,
                    false
                ),
            ]
        );
    }

    #[test]
    fn ntfs_with_wiped_start_is_found_from_backup_boot_sector() {
        let mut img = vec![0u8; 8 * MIB];
        put_ntfs(&mut img, 2 * MIB, 4 * 2048 - 1, true);
        let found = search(img);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].offset, 2 * MIB as u64);
        assert!(found[0].from_backup);
    }

    #[test]
    fn invalid_boot_sectors_are_ignored() {
        let mut img = vec![0u8; 2 * MIB];
        let mut bad = ntfs_boot(1000);
        bad[11..13].copy_from_slice(&700u16.to_le_bytes()); // impossible sector size
        img[MIB..MIB + 512].copy_from_slice(&bad);
        assert!(search(img).is_empty());
    }

    #[test]
    fn copies_of_boot_sectors_on_4kn_disks_are_known_as_copies() {
        let sector = |img: &mut Vec<u8>, at: usize, b: &[u8; 512]| {
            img[at..at + 512].copy_from_slice(b);
        };
        let mut img = vec![0u8; 16 * MIB];
        // NTFS: 512 sectors of 4096 bytes and the backup behind them.
        let mut ntfs = ntfs_boot(512);
        ntfs[11..13].copy_from_slice(&4096u16.to_le_bytes());
        ntfs[13] = 1;
        sector(&mut img, MIB, &ntfs);
        img[MIB + 4 * 4096..MIB + 4 * 4096 + 4].copy_from_slice(b"FILE");
        sector(&mut img, MIB + 512 * 4096, &ntfs);
        // The same one at 5 MB, known only from its backup.
        img[5 * MIB + 4 * 4096..5 * MIB + 4 * 4096 + 4].copy_from_slice(b"FILE");
        sector(&mut img, 5 * MIB + 512 * 4096, &ntfs);
        // FAT32 and exFAT with their copies 6 and 12 sectors on.
        put_fat32(&mut img, 9 * MIB, 256);
        let mut fat: [u8; 512] = img[9 * MIB..9 * MIB + 512].try_into().unwrap();
        img[9 * MIB..9 * MIB + 8192].fill(0);
        fat[11..13].copy_from_slice(&4096u16.to_le_bytes());
        sector(&mut img, 9 * MIB, &fat);
        sector(&mut img, 9 * MIB + 6 * 4096, &fat);
        put_exfat(&mut img, 12 * MIB, 256);
        let mut ex: [u8; 512] = img[12 * MIB..12 * MIB + 512].try_into().unwrap();
        img[12 * MIB..12 * MIB + 8192].fill(0);
        ex[108] = 12;
        sector(&mut img, 12 * MIB, &ex);
        sector(&mut img, 12 * MIB + 12 * 4096, &ex);

        let found: Vec<_> = search(img)
            .iter()
            .map(|p| (p.offset / MIB as u64, p.fs_kind, p.from_backup))
            .collect();
        assert_eq!(
            found,
            [
                (1, FileSystemKind::Ntfs, false),
                (5, FileSystemKind::Ntfs, true),
                (9, FileSystemKind::Fat32, false),
                (12, FileSystemKind::ExFat, false),
            ]
        );
    }

    #[test]
    fn boot_sectors_with_impossible_numbers_are_passed_over() {
        let mut img = vec![0u8; MIB];
        put_exfat(&mut img, 0, u64::MAX);
        let mut b = ntfs_boot((1 << 54) - 1);
        b[48..56].copy_from_slice(&((1u64 << 51) - 2).to_le_bytes());
        img[4096..4608].copy_from_slice(&b);
        assert!(search(img).is_empty());
    }
}
