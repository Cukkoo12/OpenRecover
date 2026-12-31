//! Saves a disk's partition layout to files, without writing to the disk:
//! the safe half of what TestDisk does when it "writes" a partition table.
//!
//! Two files are made next to each other:
//! - `<name>.bin`: raw copies of the disk's first and last MB (MBR, primary
//!   and backup GPT) and of every EBR sector of logical partitions;
//! - `<name>.txt`: what was found (table type, partitions, lost partitions
//!   from a search) and, for every piece of the `.bin`, where on the disk it
//!   came from, so it can be put back by hand if the table is destroyed later.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::core::device::{self, BlockDevice};
use crate::core::lost_partitions::FoundPartition;
use crate::core::types::format_bytes;

const EDGE: u64 = 1024 * 1024;

/// What [`backup_partition_table`] wrote.
#[derive(Debug, Clone)]
pub struct TableBackup {
    /// "GPT", "MBR" or "none".
    pub table: &'static str,
    pub partitions: usize,
    pub report: PathBuf,
    pub sectors: PathBuf,
}

/// One piece of the `.bin`: where it sits in the file and on the disk.
struct Chunk {
    disk_offset: u64,
    data: Vec<u8>,
    what: String,
}

/// Byte offsets of the EBRs (extended boot records) holding logical
/// partitions, following the chain from the MBR's extended partition.
fn ebr_offsets(dev: &dyn BlockDevice, sector: u64) -> Vec<u64> {
    let Ok(mbr) = dev.read_at(0, 512) else {
        return Vec::new();
    };
    if mbr.len() < 512 || mbr[510..512] != [0x55, 0xAA] {
        return Vec::new();
    }
    let lba_at = |buf: &[u8], slot: usize| {
        let off = 446 + slot * 16;
        (
            buf[off + 4],
            u32::from_le_bytes(buf[off + 8..off + 12].try_into().unwrap()) as u64,
        )
    };
    let mut out = Vec::new();
    for slot in 0..4 {
        let (ptype, ext_lba) = lba_at(&mbr, slot);
        if !device::is_extended_type(ptype) || ext_lba == 0 {
            continue;
        }
        let mut seen = std::collections::HashSet::new();
        let mut ebr_lba = ext_lba;
        while out.len() < 256 && seen.insert(ebr_lba) {
            let Ok(ebr) = dev.read_at(ebr_lba * sector, 512) else {
                break;
            };
            if ebr.len() < 512 || ebr[510..512] != [0x55, 0xAA] {
                break;
            }
            out.push(ebr_lba * sector);
            let (next_type, next) = lba_at(&ebr, 1);
            if !device::is_extended_type(next_type) || next == 0 {
                break;
            }
            ebr_lba = ext_lba + next;
        }
    }
    out
}

/// Saves the partition layout of the whole disk `dev` (named `title` in the
/// report) next to `report_path` (`.txt`; the sectors go to the same name with
/// `.bin`). `lost` are partitions a lost-partition search found, if one ran.
pub fn backup_partition_table(
    dev: &dyn BlockDevice,
    title: &str,
    lost: &[FoundPartition],
    report_path: &Path,
) -> io::Result<TableBackup> {
    let total = dev.total_size();
    let sector = u64::from(dev.sector_size().max(512));
    let parts = device::parse_partitions(dev);
    let gpt = dev
        .read_at(sector, 8)
        .is_ok_and(|h| h.as_slice() == b"EFI PART");
    let mbr_ok = dev
        .read_at(510, 2)
        .is_ok_and(|b| b.as_slice() == [0x55, 0xAA]);
    let table = if gpt {
        "GPT"
    } else if mbr_ok {
        "MBR"
    } else {
        "none"
    };

    let mut chunks = Vec::new();
    let head = EDGE.min(total);
    chunks.push(Chunk {
        disk_offset: 0,
        data: dev.read_at(0, head as usize)?,
        what: "start of disk: MBR, GPT header and partition entries".into(),
    });
    let tail = head.max(total.saturating_sub(EDGE));
    if total > tail {
        chunks.push(Chunk {
            disk_offset: tail,
            data: dev.read_at(tail, (total - tail) as usize)?,
            what: "end of disk: backup GPT entries and header".into(),
        });
    }
    for off in ebr_offsets(dev, sector) {
        if off < head || off >= tail {
            continue; // already inside the start / end copy
        }
        chunks.push(Chunk {
            disk_offset: off,
            data: dev.read_at(off, sector as usize)?,
            what: "EBR (logical partition entry)".into(),
        });
    }

    let mut sectors_path = report_path.with_extension("bin");
    // Not over the report itself, nor over a file that isn't from an earlier
    // backup of the same name.
    if sectors_path == report_path || (sectors_path.exists() && !report_path.exists()) {
        sectors_path = report_path.with_extension("sectors.bin");
    }
    let mut bin = fs::File::create(&sectors_path)?;
    let mut layout = Vec::new();
    let mut file_off = 0u64;
    for c in &chunks {
        bin.write_all(&c.data)?;
        layout.push((
            file_off,
            c.disk_offset,
            c.data.len() as u64,
            c.what.as_str(),
        ));
        file_off += c.data.len() as u64;
    }
    bin.sync_all()?;

    let bin_name = sectors_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut r = String::new();
    r.push_str("OpenRecover partition table backup / bölüm tablosu yedeği\r\n");
    r.push_str("OpenRecover only read this disk; nothing was written to it.\r\n\r\n");
    r.push_str(&format!(
        "Created (UTC): {}\r\n",
        crate::core::recover::utc_stamp()
    ));
    r.push_str(&format!("Disk: {}\r\n", title));
    r.push_str(&format!(
        "Size: {} bytes ({})\r\n",
        total,
        format_bytes(total)
    ));
    r.push_str(&format!("Sector size: {} bytes\r\n", sector));
    r.push_str(&format!("Partition table: {}\r\n\r\n", table));

    r.push_str("Partitions in the table:\r\n");
    if parts.is_empty() {
        r.push_str("  (none)\r\n");
    }
    for p in &parts {
        r.push_str(&format!(
            "  #{:<3} start {:>16} bytes (LBA {:>12})  size {:>16} bytes ({:>10})  {:<8} {}\r\n",
            p.index,
            p.offset_bytes,
            p.offset_bytes / sector,
            p.size_bytes,
            format_bytes(p.size_bytes),
            p.fs_kind,
            p.label
        ));
    }
    if !lost.is_empty() {
        r.push_str("\r\nLost partitions found by \"Find Lost Partitions\" (not in the table):\r\n");
        for p in lost {
            r.push_str(&format!(
                "  start {:>16} bytes (LBA {:>12})  size {:>16} bytes ({:>10})  {}{}\r\n",
                p.offset,
                p.offset / sector,
                p.size,
                format_bytes(p.size),
                p.fs_kind,
                if p.from_backup {
                    "  (from backup boot sector)"
                } else {
                    ""
                }
            ));
        }
    }

    r.push_str(&format!("\r\nSaved sectors in {}:\r\n", bin_name));
    r.push_str("  file offset        disk offset        length  contents\r\n");
    for (fo, d, len, what) in &layout {
        r.push_str(&format!(
            "  {:>11}  {:>17}  {:>12}  {}\r\n",
            fo, d, len, what
        ));
    }
    r.push_str(
        "\r\nPutting a piece back (only if this disk's table is destroyed later, \
         only onto THIS disk, and only after imaging the disk first):\r\n  \
         Linux:   dd if=<bin> of=/dev/sdX bs=512 skip=<file offset/512> seek=<disk offset/512> \
         count=<length/512> conv=notrunc\r\n  \
         Windows: open the .bin and the disk in a hex editor (e.g. HxD, as administrator) \
         and copy the bytes over.\r\n\
         Writing the wrong piece or onto the wrong disk destroys data. When unsure, \
         recover the files with OpenRecover instead (scan the lost partitions above).\r\n",
    );
    fs::write(report_path, r.as_bytes())?;

    Ok(TableBackup {
        table,
        partitions: parts.len(),
        report: report_path.to_path_buf(),
        sectors: sectors_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::FileSystemKind;

    struct Mem(Vec<u8>);
    impl BlockDevice for Mem {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let o = (offset as usize).min(self.0.len());
            Ok(self.0[o..(o + len).min(self.0.len())].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.0.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    fn entry(buf: &mut [u8], at: usize, slot: usize, ptype: u8, start: u32, n: u32) {
        let off = at + 446 + slot * 16;
        buf[off + 4] = ptype;
        buf[off + 8..off + 12].copy_from_slice(&start.to_le_bytes());
        buf[off + 12..off + 16].copy_from_slice(&n.to_le_bytes());
        buf[at + 510] = 0x55;
        buf[at + 511] = 0xAA;
    }

    #[test]
    fn mbr_with_logical_partitions_is_saved_with_its_ebrs() {
        // 8 MB disk: primary at LBA 2048, extended from LBA 6144 with two
        // logical partitions; the second EBR lies outside the first/last MB.
        let mut d = vec![0u8; 8 * 1024 * 1024];
        entry(&mut d, 0, 0, 0x07, 2048, 2048);
        entry(&mut d, 0, 1, 0x0F, 6144, 8000);
        entry(&mut d, 6144 * 512, 0, 0x07, 64, 1000);
        entry(&mut d, 6144 * 512, 1, 0x05, 5000, 2000);
        entry(&mut d, (6144 + 5000) * 512, 0, 0x0B, 64, 1000);
        let lost = [FoundPartition {
            offset: 7 * 1024 * 1024 + 4096,
            size: 4096,
            fs_kind: FileSystemKind::ExFat,
            from_backup: false,
        }];
        let dir = std::env::temp_dir().join(format!("openrecover_pt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let report = dir.join("disk_partitions.txt");
        let out = backup_partition_table(&Mem(d.clone()), "Test disk", &lost, &report).unwrap();

        assert_eq!(out.table, "MBR");
        assert_eq!(out.partitions, 3);
        let bin = fs::read(&out.sectors).unwrap();
        // start MB + end MB + the two EBRs (both outside the start MB)
        assert_eq!(bin.len(), 2 * 1024 * 1024 + 2 * 512);
        assert_eq!(&bin[..512], &d[..512], "MBR copied first");
        let ebr2 = (6144 + 5000) * 512;
        assert_eq!(
            &bin[2 * 1024 * 1024 + 512..],
            &d[ebr2..ebr2 + 512],
            "second EBR"
        );
        let text = fs::read_to_string(&out.report).unwrap();
        assert!(text.contains("Partition table: MBR"));
        assert!(text.contains(&format!("{:>17}", ebr2)), "{}", text);
        assert!(text.contains("Lost partitions found"));
        assert!(text.contains("exFAT"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_without_a_table_still_gets_a_report() {
        let dir = std::env::temp_dir().join(format!("openrecover_pt0_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let report = dir.join("blank.txt");
        let out =
            backup_partition_table(&Mem(vec![0u8; 64 * 1024]), "Blank", &[], &report).unwrap();
        assert_eq!((out.table, out.partitions), ("none", 0));
        assert_eq!(fs::read(&out.sectors).unwrap().len(), 64 * 1024);
        assert!(fs::read_to_string(&out.report).unwrap().contains("(none)"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn small_disks_and_odd_names_are_saved_whole() {
        let dir = std::env::temp_dir().join(format!("openrecover_pt1_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 1.5 MB: the start and the end meet, and the backup GPT is in the end.
        let disk: Vec<u8> = (0..3 * 512 * 1024).map(|i| (i / 512) as u8).collect();
        let save = |name: &str| {
            let report = dir.join(name);
            backup_partition_table(&Mem(disk.clone()), "Small", &[], &report).unwrap()
        };
        let out = save("small.txt");
        assert!(fs::read(&out.sectors).unwrap() == disk);

        // A report called .bin keeps its text, and the sectors theirs.
        let out = save("table.bin");
        assert_ne!(out.report, out.sectors);
        assert!(fs::read_to_string(&out.report).unwrap().contains("Small"));
        assert!(fs::read(&out.sectors).unwrap() == disk);

        // Somebody's own .bin of that name is not written over.
        fs::write(dir.join("mine.bin"), b"precious").unwrap();
        let out = save("mine.txt");
        assert_eq!(fs::read(dir.join("mine.bin")).unwrap(), b"precious");
        assert!(fs::read(&out.sectors).unwrap() == disk);
        // The same backup again replaces both of its files.
        assert_eq!(save("small.txt").sectors, dir.join("small.bin"));
        let _ = fs::remove_dir_all(&dir);
    }
}
