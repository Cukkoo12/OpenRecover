//! Which parts of a disk hold live files, so a deep scan can look only at free
//! space (PhotoRec's "Free" mode): faster, and no carved copies of files that
//! were never deleted.

use std::sync::Arc;

use crate::core::device::{self, BlockDevice, SliceBlockDevice};
use crate::core::types::FileSystemKind;
use crate::core::{apfs, ext4, fat, hfs, ntfs};

/// One volume's area on the device.
struct Region {
    start: u64,
    end: u64,
    /// `None`: the whole region is file-system metadata (boot sector, FATs).
    /// `Some`: bit `n` set = cluster `n` (at `start + n * cluster_size`) in use.
    used: Option<Vec<u8>>,
    cluster_size: u64,
}

/// Allocation map of a device. Bytes outside every known volume (unpartitioned
/// space, unknown file systems) count as free, so they are still scanned.
#[derive(Default)]
pub struct AllocMap {
    regions: Vec<Region>,
}

impl AllocMap {
    /// Builds the map for a volume (`fs_kind` known) or for a whole disk, from
    /// its partition table. `None` when no volume's allocation could be read.
    pub fn build(dev: &Arc<dyn BlockDevice>, fs_kind: FileSystemKind) -> Option<Self> {
        let mut map = AllocMap::default();
        if !map.add_volume(dev.as_ref(), 0, fs_kind) {
            for part in device::parse_partitions(dev.as_ref()) {
                let slice =
                    SliceBlockDevice::new(Arc::clone(dev), part.offset_bytes, part.size_bytes);
                map.add_volume(&slice, part.offset_bytes, part.fs_kind);
            }
        }
        map.regions.sort_by_key(|r| r.start);
        (!map.regions.is_empty()).then_some(map)
    }

    fn add_volume(&mut self, vol: &dyn BlockDevice, base: u64, kind: FileSystemKind) -> bool {
        let fat_map = match kind {
            FileSystemKind::Ntfs => {
                let Some((cluster_size, bitmap)) = ntfs::volume_allocation(vol) else {
                    return false;
                };
                let end = base + (bitmap.len() as u64 * 8 * cluster_size).min(vol.total_size());
                self.regions.push(Region {
                    start: base,
                    end,
                    used: Some(bitmap),
                    cluster_size,
                });
                return true;
            }
            FileSystemKind::Ext4 => {
                let Some((block_size, bitmap)) = ext4::volume_allocation(vol) else {
                    return false;
                };
                let end = base + (bitmap.len() as u64 * 8 * block_size).min(vol.total_size());
                self.regions.push(Region {
                    start: base,
                    end,
                    used: Some(bitmap),
                    cluster_size: block_size,
                });
                return true;
            }
            FileSystemKind::HfsPlus | FileSystemKind::Apfs => {
                let alloc = if kind == FileSystemKind::Apfs {
                    apfs::volume_allocation(vol)
                } else {
                    hfs::volume_allocation(vol)
                };
                let Some((block_size, bitmap)) = alloc else {
                    return false;
                };
                let end = base + (bitmap.len() as u64 * 8 * block_size).min(vol.total_size());
                self.regions.push(Region {
                    start: base,
                    end,
                    used: Some(bitmap),
                    cluster_size: block_size,
                });
                return true;
            }
            FileSystemKind::ExFat => fat::exfat_allocation(vol),
            FileSystemKind::Fat32 => fat::fat32_allocation(vol),
            _ => None,
        };
        let Some(m) = fat_map else {
            return false;
        };
        let data_start = base + m.data_offset.min(vol.total_size());
        if data_start > base {
            self.regions.push(Region {
                start: base,
                end: data_start,
                used: None,
                cluster_size: 1,
            });
        }
        let data_len = (m.used.len() as u64 * 8 * m.cluster_size)
            .min(vol.total_size().saturating_sub(m.data_offset));
        self.regions.push(Region {
            start: data_start,
            end: data_start + data_len,
            used: Some(m.used),
            cluster_size: m.cluster_size.max(1),
        });
        true
    }

    fn region_at(&self, off: u64) -> Option<&Region> {
        let i = self.regions.partition_point(|r| r.start <= off);
        let r = self.regions.get(i.checked_sub(1)?)?;
        (off < r.end).then_some(r)
    }

    /// Whether the byte at `off` belongs to a live file or to metadata.
    pub fn is_used(&self, off: u64) -> bool {
        let Some(r) = self.region_at(off) else {
            return false;
        };
        let Some(bits) = &r.used else {
            return true;
        };
        let c = (off - r.start) / r.cluster_size;
        bits.get((c / 8) as usize)
            .is_some_and(|b| (b >> (c % 8)) & 1 == 1)
    }

    /// Cluster size of the volume area holding `off` (1 for metadata areas).
    pub fn cluster_size_at(&self, off: u64) -> Option<u64> {
        self.region_at(off).map(|r| r.cluster_size)
    }

    /// Whether any byte of `off..off + len` belongs to a live file or to metadata.
    pub fn any_used(&self, off: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let end = off.saturating_add(len);
        let i = self.regions.partition_point(|r| r.end <= off);
        self.regions[i..]
            .iter()
            .take_while(|r| r.start < end)
            .any(|r| {
                let Some(bits) = &r.used else {
                    return true;
                };
                let mut c = (off.max(r.start) - r.start) / r.cluster_size;
                let last = (end.min(r.end) - r.start).div_ceil(r.cluster_size);
                while c < last {
                    match bits.get((c / 8) as usize) {
                        None => return false,
                        // Eight free clusters at once.
                        Some(0) => c = (c / 8 + 1) * 8,
                        Some(b) if (b >> (c % 8)) & 1 == 1 => return true,
                        Some(_) => c += 1,
                    }
                }
                false
            })
    }

    /// Whether every byte of `off..off + len` is in use (nothing to scan there).
    pub fn all_used(&self, off: u64, len: u64) -> bool {
        let end = off.saturating_add(len);
        let mut o = off;
        while o < end {
            let Some(r) = self.region_at(o) else {
                return false;
            };
            match &r.used {
                None => o = r.end,
                Some(_) => {
                    if !self.is_used(o) {
                        return false;
                    }
                    let c = (o - r.start) / r.cluster_size;
                    o = (r.start + (c + 1) * r.cluster_size).min(r.end);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{FilePayload, ScanOptions};
    use std::io;
    use std::sync::atomic::AtomicBool;

    struct MemDev(Vec<u8>);
    impl BlockDevice for MemDev {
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

    #[test]
    fn free_space_carving_skips_files_in_used_clusters() {
        // 4 MB disk, 4 KB clusters; PDFs at clusters 1 (in use) and 600 (free).
        let mut disk = vec![0u8; 4 << 20];
        let pdf = b"%PDF-1.4\nhello world\n%%EOF\n";
        disk[4096..4096 + pdf.len()].copy_from_slice(pdf);
        disk[600 * 4096..600 * 4096 + pdf.len()].copy_from_slice(pdf);
        let mut bits = vec![0u8; 1024 / 8];
        bits[0] = 0b10; // cluster 1
        for b in bits.iter_mut().skip(64) {
            *b = 0xFF; // clusters 512..1023, i.e. the second 2 MB block...
        }
        bits[600 / 8] &= !(1 << (600 % 8)); // ...except cluster 600
        let alloc = map(vec![Region {
            start: 0,
            end: 1024 * 4096,
            used: Some(bits),
            cluster_size: 4096,
        }]);
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let carve = |m: Option<&AllocMap>| -> Vec<u64> {
            let (entries, _) = crate::core::carver::scan_carve_masked(
                &dev,
                &ScanOptions::default(),
                m,
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap();
            entries
                .iter()
                .map(|e| match &e.payload {
                    FilePayload::Extents { runs, .. } => runs[0].0.unwrap(),
                    _ => unreachable!(),
                })
                .collect()
        };
        assert_eq!(carve(None), [4096, 600 * 4096]);
        assert_eq!(carve(Some(&alloc)), [600 * 4096]);
    }

    fn map(regions: Vec<Region>) -> AllocMap {
        AllocMap { regions }
    }

    #[test]
    fn a_cluster_cut_off_at_the_end_does_not_hide_what_follows() {
        let m = map(vec![Region {
            start: 0,
            end: 150,
            used: Some(vec![0b11]),
            cluster_size: 100,
        }]);
        assert!(m.all_used(0, 150));
        assert!(!m.all_used(100, 60));
    }

    #[test]
    fn lookups_follow_cluster_bits_and_metadata() {
        let m = map(vec![
            Region {
                start: 0,
                end: 1000,
                used: None,
                cluster_size: 1,
            },
            Region {
                start: 1000,
                end: 1000 + 8 * 100,
                used: Some(vec![0b0000_0101]),
                cluster_size: 100,
            },
        ]);
        assert!(m.is_used(0) && m.is_used(999)); // metadata
        assert!(m.is_used(1000) && m.is_used(1099)); // cluster 0
        assert!(!m.is_used(1100)); // cluster 1 free
        assert!(m.is_used(1200)); // cluster 2
        assert!(!m.is_used(5000)); // outside every volume
        assert!(m.all_used(0, 1100));
        assert!(!m.all_used(0, 1101));
        assert!(m.all_used(1200, 100));
        assert!(!m.all_used(1200, 101));
        assert!(m.any_used(999, 2) && m.any_used(1100, 101));
        assert!(!m.any_used(1100, 100)); // only cluster 1
        assert!(!m.any_used(1300, 9000)); // to the end and past it
        assert!(!m.any_used(500, 0) && !m.any_used(1050, 0)); // nothing at all
    }
}
