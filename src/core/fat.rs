use std::collections::HashSet;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::stitch::{self, Volume};
use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

/// Reads FAT entries (4 bytes each on FAT32 and exFAT) through a window, so that
/// following a long chain isn't one device read per cluster.
struct FatLinks<'a> {
    dev: &'a dyn BlockDevice,
    fat_offset: u64,
    /// The bits of an entry that count.
    mask: u32,
    window: Vec<u8>,
    /// The window read last, so that an unreadable one isn't tried again.
    window_at: Option<u64>,
}

impl<'a> FatLinks<'a> {
    const WINDOW: u64 = 64 * 1024;

    fn new(dev: &'a dyn BlockDevice, fat_offset: u64) -> Self {
        Self {
            dev,
            fat_offset,
            mask: 0x0FFF_FFFF,
            window: Vec::new(),
            window_at: None,
        }
    }

    /// An exFAT volume's: all 32 bits of an entry count.
    fn exfat(dev: &'a dyn BlockDevice, fat_offset: u64) -> Self {
        Self {
            mask: u32::MAX,
            ..Self::new(dev, fat_offset)
        }
    }

    /// `cluster`'s entry: the next cluster, or [`END_OF_CHAIN`].
    fn get(&mut self, cluster: u32) -> Option<u32> {
        let mask = self.mask;
        let entry = |b: &[u8]| {
            let next = u32::from_le_bytes(b.get(..4)?.try_into().unwrap()) & mask;
            Some(if next >= mask - 7 { END_OF_CHAIN } else { next })
        };
        let at = u64::from(cluster) * 4;
        let start = at - at % Self::WINDOW;
        if self.window_at != Some(start) {
            self.window = self
                .dev
                .read_at(self.fat_offset + start, Self::WINDOW as usize)
                .unwrap_or_default();
            self.window_at = Some(start);
        }
        self.window
            .get((at - start) as usize..)
            .and_then(entry)
            // A bad sector elsewhere in the window, or the end of the device.
            .or_else(|| entry(&self.dev.read_at(self.fat_offset + at, 4).ok()?))
    }
}

/// Any end-of-chain mark, as [`FatLinks::get`] gives it.
const END_OF_CHAIN: u32 = u32::MAX;

/// The most clusters a FAT32 and an exFAT volume can have: higher numbers are
/// marks.
const MAX_FAT32_CLUSTERS: u64 = 0x0FFF_FFF5;
const MAX_EXFAT_CLUSTERS: u64 = 0xFFFF_FFF5;

fn follow_fat32_chain(
    dev: &dyn BlockDevice,
    fat_offset: u64,
    start_cluster: u32,
    max_clusters: u64,
    limit_clusters: usize,
) -> Vec<u32> {
    let links = FatLinks::new(dev, fat_offset);
    follow_chain(links, start_cluster, max_clusters, limit_clusters)
}

fn follow_chain(
    mut links: FatLinks,
    start_cluster: u32,
    max_clusters: u64,
    limit_clusters: usize,
) -> Vec<u32> {
    let mut chain = Vec::new();
    if start_cluster < 2 || (start_cluster as u64) >= max_clusters + 2 {
        return chain;
    }
    let mut seen = HashSet::new();
    let mut cur = start_cluster;
    while chain.len() < limit_clusters && seen.insert(cur) {
        chain.push(cur);
        match links.get(cur) {
            Some(next) if next >= 2 && (next as u64) < max_clusters + 2 => cur = next,
            _ => break,
        }
    }
    chain
}

/// The clusters of a file that is gone, and whether they are known for sure.
struct GoneChain {
    clusters: Vec<u32>,
    /// Every link was there and the last one ended the chain.
    whole: bool,
}

/// Where a deleted exFAT file that isn't one run of clusters was stored, or a
/// file from before a format. exFAT marks free clusters in its bitmap only:
/// neither deleting nor a quick format clears their FAT links, nor those of a
/// FAT32 volume that was there before. From the first link that is lost, or that
/// belongs to a newer file (`in_use`), the rest is taken to follow in one run.
fn gone_chain(
    mut links: Option<FatLinks>,
    first: u32,
    cluster_count: u64,
    needed: usize,
    in_use: &dyn Fn(u32) -> bool,
) -> GoneChain {
    let valid = |c: u32| c >= 2 && u64::from(c) < cluster_count + 2;
    let mut clusters = Vec::new();
    let mut seen = HashSet::new();
    let mut whole = needed <= 1;
    let mut cur = first;
    while clusters.len() < needed && valid(cur) {
        clusters.push(cur);
        seen.insert(cur);
        let link = match links.as_mut() {
            Some(l) if !in_use(cur) => l.get(cur),
            _ => None,
        };
        if clusters.len() == needed {
            whole |= link.is_some_and(|n| n >= END_OF_CHAIN);
            break;
        }
        cur = match link {
            Some(n) if valid(n) && !seen.contains(&n) => n,
            _ => {
                links = None;
                cur + 1
            }
        };
    }
    GoneChain { clusters, whole }
}

/// Whether any cluster in `chain` has a non-zero FAT32 entry. Reads the FAT once
/// per run of consecutive clusters instead of 4 bytes per cluster, which made
/// scanning large deleted files crawl.
fn fat32_any_in_use(dev: &dyn BlockDevice, fat_offset: u64, chain: &[u32]) -> bool {
    const MAX_READ: usize = 1024 * 1024;
    let mut i = 0;
    while i < chain.len() {
        let first = chain[i];
        let mut n = 1usize;
        while i + n < chain.len()
            && chain[i + n] == first.wrapping_add(n as u32)
            && n * 4 < MAX_READ
        {
            n += 1;
        }
        let Ok(buf) = dev.read_at(fat_offset + u64::from(first) * 4, n * 4) else {
            return false;
        };
        if buf
            .as_chunks::<4>()
            .0
            .iter()
            .any(|e| u32::from_le_bytes(*e) & 0x0FFF_FFFF != 0)
        {
            return true;
        }
        i += n;
    }
    false
}

/// The clusters `size` bytes take, but no more than a damaged entry's size could
/// have on this volume (one over, so that it still counts as cut short).
fn clusters_for(size: u64, cluster_size: u64, cluster_count: u64) -> usize {
    size.div_ceil(cluster_size).clamp(1, cluster_count + 1) as usize
}

/// The clusters of a volume that fit on the device: a damaged boot sector can
/// claim billions, and an image can be cut off.
fn on_device(dev: &dyn BlockDevice, cluster_count: u64, cluster_size: u64) -> u64 {
    match dev.total_size() {
        0 => cluster_count,
        size => cluster_count.min(size.div_ceil(cluster_size)),
    }
}

/// `n` clusters from `first`, as far as the volume goes.
fn run_of(first: u32, n: usize, cluster_count: u64) -> Vec<u32> {
    let end = (u64::from(first) + n as u64).min(cluster_count + 2);
    (first..end as u32).collect()
}

/// How much of the volume a scan that isn't asked to read all of it may read to
/// find the pieces of videos.
const QUICK_STITCH: u64 = 8 << 30;

/// Puts the videos among `entries[i]` for `i` in `which`, FAT32 files whose
/// links are gone, back together from their own index (see [`crate::core::stitch`]).
fn stitch_videos(
    volume: &Volume,
    entries: &mut [RecoveredEntry],
    which: &[usize],
    budget: u64,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) {
    let first = |e: &RecoveredEntry| match e.source {
        EntrySource::Fat32(c) => c,
        _ => 0,
    };
    // Entries for the same file, as after it was moved, are done once.
    let mut files: Vec<(u32, u64)> = which
        .iter()
        .map(|&i| &entries[i])
        .filter(|e| stitch::is_video(&e.ext) && !matches!(e.payload, FilePayload::Empty))
        .map(|e| (first(e), e.size))
        .collect();
    files.sort_unstable();
    files.dedup();
    if files.is_empty() {
        return;
    }
    let found = entries.len();
    let done = stitch::reassemble(volume, &files, budget, cancel, &mut |fraction, left| {
        progress_cb(ScanEvent::Progress {
            stage: "Video Pieces".to_string(),
            fraction: fraction.min(1.0),
            found_count: found,
            detail: format!("{left} videos"),
        });
    });
    for &i in which {
        let e = &mut entries[i];
        let Ok(at) = files.binary_search(&(first(e), e.size)) else {
            continue;
        };
        if !stitch::is_video(&e.ext) {
            continue;
        }
        let Some(p) = &done[at] else { continue };
        if p.whole {
            e.health = FileHealth::Intact;
        } else if e.health == FileHealth::Intact {
            e.health = FileHealth::PartialOrCorrupted;
        }
        e.payload = FilePayload::Extents {
            runs: clusters_to_byte_runs(&p.clusters, volume.base, volume.cluster),
            unit_bytes: 1,
            file_size: e.size,
            compressed: false,
            compression_unit_bytes: 0,
        };
    }
}

fn clusters_to_byte_runs(
    clusters: &[u32],
    data_offset: u64,
    cluster_size: u64,
) -> Vec<(Option<u64>, u64)> {
    let mut runs: Vec<(Option<u64>, u64)> = Vec::new();
    for &c in clusters {
        if c < 2 {
            // Off the volume: nothing to read, but what follows keeps its place.
            runs.push((None, cluster_size));
            continue;
        }
        let byte_off = data_offset + ((c - 2) as u64) * cluster_size;
        if let Some((Some(last_off), byte_len)) = runs.last_mut() {
            if *last_off + *byte_len == byte_off {
                *byte_len += cluster_size;
                continue;
            }
        }
        runs.push((Some(byte_off), cluster_size));
    }
    runs
}

/// FAT and exFAT store local wall-clock time, not UTC. Converts to UTC using the
/// zone exFAT recorded (UtcOffset byte: bit 7 = valid, low 7 bits = signed
/// 15-minute steps) or, failing that, `machine_offset` (this PC's current zone).
fn local_to_utc(local_unix: i64, exfat_utc_offset: Option<u8>, machine_offset: i64) -> i64 {
    if local_unix == 0 {
        return 0;
    }
    let offset = match exfat_utc_offset {
        Some(b) if b & 0x80 != 0 => {
            let steps = ((b << 1) as i8 >> 1) as i64; // sign-extend 7 bits
            steps * 15 * 60
        }
        _ => machine_offset,
    };
    local_unix - offset
}

fn dos_time_to_unix(dos_date: u16, dos_time: u16) -> i64 {
    if dos_date == 0 {
        return 0;
    }
    let year = ((dos_date >> 9) & 0x7F) as i64 + 1980;
    let month = ((dos_date >> 5) & 0x0F) as i64;
    let day = (dos_date & 0x1F) as i64;
    let hour = ((dos_time >> 11) & 0x1F) as i64;
    let min = ((dos_time >> 5) & 0x3F) as i64;
    let sec = ((dos_time & 0x1F) * 2) as i64;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0;
    }
    // Simple days-since-epoch calculation (accurate for 1980..2099)
    let mut days = 0i64;
    for y in 1970..year {
        let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
        days += if leap { 366 } else { 365 };
    }
    let leap_cur = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let mdays = [
        31,
        if leap_cur { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for m in 1..month {
        days += mdays[(m - 1) as usize];
    }
    days += day - 1;
    days * 86400 + hour * 3600 + min * 60 + sec
}

pub mod old_dirs;

/// Byte ranges of every folder cluster the normal scan of this FAT32 / exFAT
/// volume reads, deleted folders included. Empty for other kinds.
pub(crate) fn tree_dir_ranges(dev: &Arc<dyn BlockDevice>, kind: FileSystemKind) -> Vec<(u64, u64)> {
    let never = AtomicBool::new(false);
    let mut dirs = Vec::new();
    let _ = match kind {
        FileSystemKind::ExFat => scan_exfat_dirs(dev, false, &never, &mut |_| {}, &mut dirs),
        FileSystemKind::Fat32 => scan_fat32_dirs(dev, false, &never, &mut |_| {}, &mut dirs),
        _ => return dirs,
    };
    dirs
}

// ==================================== exFAT ====================================

/// Reads the exFAT allocation bitmap (root directory entry 0x81): bit `n` is set
/// when cluster `n + 2` is in use.
fn read_exfat_bitmap(
    dev: &dyn BlockDevice,
    fat_offset: u64,
    heap_offset: u64,
    cluster_size: u64,
    cluster_count: u64,
    root_cluster: u32,
) -> Option<Vec<u8>> {
    let cluster_bytes = |c: u32| -> Option<Vec<u8>> {
        if c < 2 || (c as u64) >= cluster_count + 2 {
            return None;
        }
        let at = heap_offset + (c as u64 - 2) * cluster_size;
        dev.read_at(at, cluster_size as usize).ok()
    };
    let follow = |first: u32, limit: usize| {
        follow_chain(
            FatLinks::exfat(dev, fat_offset),
            first,
            cluster_count,
            limit,
        )
    };

    let root_chain = follow(root_cluster, 64);
    let mut found = None;
    'dirs: for c in root_chain {
        let dir = cluster_bytes(c)?;
        for e in dir.as_chunks::<32>().0 {
            match e[0] {
                0x00 => break 'dirs,
                0x81 => {
                    let first = u32::from_le_bytes(e[20..24].try_into().unwrap());
                    let len = u64::from_le_bytes(e[24..32].try_into().unwrap());
                    found = Some((first, len));
                    break 'dirs;
                }
                _ => {}
            }
        }
    }
    let (first, len) = found?;
    if len == 0 || len > (cluster_count / 8 + cluster_size).min(dev.total_size()) {
        return None;
    }

    let needed = len.div_ceil(cluster_size) as usize;
    let mut chain = follow(first, needed);
    if chain.len() < needed {
        chain = (0..needed as u32)
            .map(|i| first.saturating_add(i))
            .collect();
    }
    let mut bitmap = Vec::with_capacity(len as usize);
    for c in chain {
        bitmap.extend_from_slice(&cluster_bytes(c)?);
    }
    // Cut off, it would make files stored behind that point look untouched.
    if bitmap.len() < len as usize {
        return None;
    }
    bitmap.truncate(len as usize);
    Some(bitmap)
}

/// Which data clusters of a FAT32 / exFAT volume are in use: bit `n` of
/// `used` is cluster `n + 2`, which starts at `data_offset + n * cluster_size`.
pub(crate) struct ClusterMap {
    pub data_offset: u64,
    pub cluster_size: u64,
    pub used: Vec<u8>,
    /// Where an exFAT volume's root folder starts.
    pub root: Option<u64>,
}

/// exFAT allocation bitmap as a [`ClusterMap`].
pub(crate) fn exfat_allocation(dev: &dyn BlockDevice) -> Option<ClusterMap> {
    let (boot, _) = crate::core::device::read_boot_sector(dev, FileSystemKind::ExFat, &|b| {
        b.len() >= 512 && &b[3..11] == b"EXFAT   "
    })
    .ok()?;
    // A damaged one without a backup comes back as it is.
    if boot.len() < 512 || &boot[3..11] != b"EXFAT   " {
        return None;
    }
    let (sec_shift, spc_shift) = (boot[108], boot[109]);
    if !(9..=12).contains(&sec_shift) || u32::from(sec_shift) + u32::from(spc_shift) > 25 {
        return None;
    }
    let sector_size = 1u64 << sec_shift;
    let cluster_size = sector_size << spc_shift;
    let fat_offset = u32::from_le_bytes(boot[80..84].try_into().unwrap()) as u64 * sector_size;
    let heap = u32::from_le_bytes(boot[88..92].try_into().unwrap()) as u64 * sector_size;
    let count = u64::from(u32::from_le_bytes(boot[92..96].try_into().unwrap()));
    let count = count.min(MAX_EXFAT_CLUSTERS);
    let root = u32::from_le_bytes(boot[96..100].try_into().unwrap());
    let used = read_exfat_bitmap(dev, fat_offset, heap, cluster_size, count, root)?;
    Some(ClusterMap {
        data_offset: heap,
        cluster_size,
        used,
        root: Some(heap + u64::from(root.saturating_sub(2)) * cluster_size),
    })
}

/// FAT32 cluster use (a non-zero FAT entry) as a [`ClusterMap`].
pub(crate) fn fat32_allocation(dev: &dyn BlockDevice) -> Option<ClusterMap> {
    let (boot, _) =
        crate::core::device::read_boot_sector(dev, FileSystemKind::Fat32, &fat32_boot_ok).ok()?;
    if !fat32_boot_ok(&boot) {
        return None;
    }
    let bps = u16::from_le_bytes([boot[11], boot[12]]) as u64;
    let spc = (boot[13] as u64).max(1);
    let reserved = u16::from_le_bytes([boot[14], boot[15]]) as u64;
    let num_fats = (boot[16] as u64).max(1);
    let fat_sz32 = u32::from_le_bytes(boot[36..40].try_into().unwrap()) as u64;
    let total_secs = match u16::from_le_bytes([boot[19], boot[20]]) as u64 {
        0 => u32::from_le_bytes(boot[32..36].try_into().unwrap()) as u64,
        s => s,
    };
    let fat_offset = reserved * bps;
    let data_offset = (reserved + num_fats * fat_sz32) * bps;
    let count = total_secs.saturating_sub(reserved + num_fats * fat_sz32) / spc;
    // A FAT entry is 4 bytes, so the FAT can't describe more clusters than it holds.
    let count = count
        .min((fat_sz32 * bps / 4).saturating_sub(2))
        .min(MAX_FAT32_CLUSTERS);

    let mut used = vec![0u8; count.div_ceil(8) as usize];
    const CHUNK: u64 = 1 << 20; // entries are read 1 MB at a time
    let mut c = 0u64;
    while c < count {
        let n = (count - c).min(CHUNK / 4);
        let buf = dev
            .read_at(fat_offset + (c + 2) * 4, (n * 4) as usize)
            .ok()?;
        if buf.len() < 4 {
            break;
        }
        for (i, e) in buf.as_chunks::<4>().0.iter().enumerate() {
            if u32::from_le_bytes(*e) & 0x0FFF_FFFF != 0 {
                let bit = c + i as u64;
                used[(bit / 8) as usize] |= 1 << (bit % 8);
            }
        }
        c += (buf.len() / 4) as u64;
    }
    Some(ClusterMap {
        data_offset,
        cluster_size: bps * spc,
        used,
        root: None,
    })
}

/// Scan an exFAT volume for deleted files.
pub fn scan_exfat(
    dev: &Arc<dyn BlockDevice>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_exfat_ex(dev, false, cancel, progress_cb)
}

/// Scan an exFAT volume; `include_existing` also lists files that are not
/// deleted. A damaged boot sector is read from the backup boot region
/// (sector 12), which also turns `include_existing` on.
pub fn scan_exfat_ex(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_exfat_dirs(dev, include_existing, cancel, progress_cb, &mut Vec::new())
}

/// [`scan_exfat_ex`] that also notes the byte range of every folder cluster
/// it read in `dirs`.
fn scan_exfat_dirs(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
    dirs: &mut Vec<(u64, u64)>,
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let (boot, boot_from_backup) =
        crate::core::device::read_boot_sector(dev.as_ref(), FileSystemKind::ExFat, &|b| {
            b.len() >= 512 && &b[3..11] == b"EXFAT   "
        })?;
    let include_existing = include_existing || boot_from_backup;
    if boot.len() < 512 || &boot[3..11] != b"EXFAT   " {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid exFAT boot sector",
        ));
    }
    let sec_shift = boot[108];
    let spc_shift = boot[109];
    // exFAT allows 512 B..4 KB sectors and clusters up to 32 MB (shifts sum <= 25).
    if !(9..=12).contains(&sec_shift) || u32::from(sec_shift) + u32::from(spc_shift) > 25 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid exFAT sector / cluster size",
        ));
    }
    let sector_size = 1u64 << sec_shift;
    let cluster_size = sector_size << spc_shift;
    let fat_offset = u32::from_le_bytes(boot[80..84].try_into().unwrap()) as u64 * sector_size;
    let cluster_heap_off =
        u32::from_le_bytes(boot[88..92].try_into().unwrap()) as u64 * sector_size;
    let cluster_count = u64::from(u32::from_le_bytes(boot[92..96].try_into().unwrap()));
    let cluster_count = cluster_count.min(MAX_EXFAT_CLUSTERS);
    let root_cluster = u32::from_le_bytes(boot[96..100].try_into().unwrap());

    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    if boot_from_backup {
        warnings
            .push("exFAT boot sector is damaged; used its backup copy (sector 12).".to_string());
    }

    let whole_count = cluster_count;
    let cluster_count = on_device(dev.as_ref(), cluster_count, cluster_size);

    // exFAT tracks free/used clusters in an allocation bitmap, not in the FAT.
    let alloc_bitmap = read_exfat_bitmap(
        dev.as_ref(),
        fat_offset,
        cluster_heap_off,
        cluster_size,
        whole_count,
        root_cluster,
    );
    if alloc_bitmap.is_none() {
        warnings.push(
            "exFAT scan note: allocation bitmap unreadable, overwritten files cannot be detected"
                .to_string(),
        );
    }
    let in_use = |c: u32| -> bool {
        let Some(bm) = alloc_bitmap.as_deref() else {
            return false;
        };
        let bit = (c as u64).wrapping_sub(2);
        bm.get((bit / 8) as usize)
            .is_some_and(|b| (b >> (bit % 8)) & 1 == 1)
    };

    let machine_offset = crate::core::types::local_utc_offset_secs();
    let mut visited_dirs: HashSet<u32> = HashSet::new();
    // Queue: (cluster, is_parent_deleted, no_fat_chain, dir_size_opt, dir_rel_path)
    let mut queue: Vec<(u32, bool, bool, Option<u64>, String)> =
        vec![(root_cluster, false, false, None, String::new())];
    // Deleted folders come last: the space of one can hold a live folder now.
    let mut gone_dirs = Vec::new();
    let mut next_id = 1u64;

    while let Some((dir_clus, parent_deleted, dir_nofat, dir_len_opt, prefix)) =
        queue.pop().or_else(|| gone_dirs.pop())
    {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if dir_clus < 2 || (dir_clus as u64) >= cluster_count + 2 || !visited_dirs.insert(dir_clus)
        {
            continue;
        }

        let dir_clusters = if dir_nofat {
            let cnt = dir_len_opt
                .map(|l| l.div_ceil(cluster_size).max(1) as usize)
                .unwrap_or(1)
                .min(512);
            run_of(dir_clus, cnt, cluster_count)
        } else {
            let links = FatLinks::exfat(dev.as_ref(), fat_offset);
            let c = follow_chain(links, dir_clus, cluster_count, 512);
            if c.is_empty() {
                vec![dir_clus]
            } else {
                c
            }
        };

        let mut dir_bytes = Vec::new();
        for c in dir_clusters {
            let off = cluster_heap_off + ((c - 2) as u64) * cluster_size;
            dirs.push((off, off + cluster_size));
            if let Ok(mut b) = dev.read_at(off, cluster_size as usize) {
                dir_bytes.append(&mut b);
            }
        }

        let num_entries = dir_bytes.len() / 32;
        let mut idx = 0usize;
        while idx < num_entries {
            let e = &dir_bytes[idx * 32..(idx + 1) * 32];
            let etype = e[0];
            if etype == 0x00 {
                break;
            }
            if etype == 0x85 || etype == 0x05 {
                let entry_deleted = etype == 0x05 || parent_deleted;
                let sec_count = e[1] as usize;
                let file_attrs = u16::from_le_bytes([e[4], e[5]]);
                let is_dir = (file_attrs & 0x0010) != 0;
                let mod_ts = u32::from_le_bytes(e[12..16].try_into().unwrap());
                let modified_unix = local_to_utc(
                    dos_time_to_unix((mod_ts >> 16) as u16, (mod_ts & 0xFFFF) as u16),
                    Some(e[23]), // LastModifiedUtcOffset
                    machine_offset,
                );

                if sec_count >= 2 && idx + sec_count < num_entries {
                    let s_ext = &dir_bytes[(idx + 1) * 32..(idx + 2) * 32];
                    // The parts of a set are in use or deleted together: others
                    // belong to a file whose set was written over this one.
                    if s_ext[0] == 0x40 | (etype & 0x80) {
                        let no_fat_chain = (s_ext[1] & 0x02) != 0;
                        let name_len = s_ext[3] as usize;
                        let first_cluster = u32::from_le_bytes(s_ext[20..24].try_into().unwrap());
                        let written = u64::from_le_bytes(s_ext[8..16].try_into().unwrap());
                        let data_len = u64::from_le_bytes(s_ext[24..32].try_into().unwrap());

                        let mut utf16_chars = Vec::with_capacity(name_len);
                        for k in 2..=sec_count {
                            let ne = &dir_bytes[(idx + k) * 32..(idx + k + 1) * 32];
                            if ne[0] != 0x41 | (etype & 0x80) {
                                break;
                            }
                            for pair in ne[2..32].as_chunks::<2>().0 {
                                if utf16_chars.len() >= name_len {
                                    break;
                                }
                                utf16_chars.push(u16::from_le_bytes([pair[0], pair[1]]));
                            }
                        }
                        let name = String::from_utf16_lossy(&utf16_chars);
                        if !name.is_empty() && name != "." && name != ".." {
                            let rel_path = if prefix.is_empty() {
                                name.clone()
                            } else {
                                format!("{}/{}", prefix, name)
                            };
                            if is_dir {
                                if first_cluster >= 2 {
                                    let list = if entry_deleted {
                                        &mut gone_dirs
                                    } else {
                                        &mut queue
                                    };
                                    list.push((
                                        first_cluster,
                                        entry_deleted,
                                        no_fat_chain,
                                        Some(data_len),
                                        rel_path,
                                    ));
                                }
                            } else if entry_deleted || include_existing {
                                let ext = name
                                    .rsplit('.')
                                    .next()
                                    .filter(|x| *x != name)
                                    .unwrap_or("")
                                    .to_ascii_lowercase();
                                let gone = (entry_deleted && !no_fat_chain).then(|| {
                                    gone_chain(
                                        Some(FatLinks::exfat(dev.as_ref(), fat_offset)),
                                        first_cluster,
                                        cluster_count,
                                        clusters_for(data_len, cluster_size, cluster_count),
                                        &in_use,
                                    )
                                });
                                let (mut health, payload) = build_fat_payload(
                                    dev.as_ref(),
                                    FatLinks::exfat(dev.as_ref(), fat_offset),
                                    cluster_heap_off,
                                    cluster_size,
                                    cluster_count,
                                    first_cluster,
                                    data_len,
                                    no_fat_chain,
                                    gone,
                                    !entry_deleted,
                                    &|chain: &[u32]| chain.iter().any(|&c| in_use(c)),
                                );
                                // Space was set aside for it, but not all of it
                                // was ever written: a copy that was cut off.
                                if health == FileHealth::Intact && written < data_len {
                                    health = FileHealth::PartialOrCorrupted;
                                }
                                entries.push(RecoveredEntry {
                                    id: next_id,
                                    rel_path,
                                    category: FileCategory::from_ext(&ext),
                                    ext,
                                    size: data_len,
                                    modified_unix,
                                    fs_kind: FileSystemKind::ExFat,
                                    health,
                                    source: EntrySource::ExFat(first_cluster),
                                    payload,
                                });
                                next_id += 1;
                            }
                        }
                    }
                }
            }
            // Not past the whole set: a newer one can start in the middle of a
            // deleted one.
            idx += 1;
        }

        progress_cb(ScanEvent::Progress {
            stage: "exFAT".to_string(),
            fraction: 0.5,
            found_count: entries.len(),
            detail: format!("{} dirs", visited_dirs.len()),
        });
    }

    if entries.is_empty() {
        warnings.push("No deleted exFAT directory entries found; try Deep Carving.".to_string());
    }
    Ok((entries, warnings))
}

// ==================================== FAT32 ====================================

/// The code page 8.3 names are written in: the system's OEM page on Windows
/// (857 on a Turkish one), 437 elsewhere, as Linux mounts FAT by default.
#[cfg(windows)]
fn oem_codepage() -> u32 {
    // SAFETY: takes no arguments.
    unsafe { windows_sys::Win32::Globalization::GetOEMCP() }
}

#[cfg(not(windows))]
fn oem_codepage() -> u32 {
    437
}

#[cfg(windows)]
fn oem_to_string(bytes: &[u8], codepage: u32) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    let mut wide = [0u16; 32];
    // SAFETY: both pointers come with the length of their buffer.
    let n = unsafe {
        MultiByteToWideChar(
            codepage,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    if n > 0 {
        String::from_utf16_lossy(&wide[..n as usize])
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(not(windows))]
fn oem_to_string(bytes: &[u8], _codepage: u32) -> String {
    /// Code page 437, bytes 0x80..=0xFF.
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    bytes
        .iter()
        .map(|&b| match b {
            0..=0x7F => b as char,
            _ => HIGH.chars().nth(usize::from(b - 0x80)).unwrap_or('_'),
        })
        .collect()
}

/// An 8.3 name as Windows shows it. Names that are all lower case are stored
/// in capitals with two flag bits in byte 12 instead of a long name.
fn decode_sfn(raw: &[u8]) -> String {
    decode_sfn_in(raw, oem_codepage())
}

fn decode_sfn_in(raw: &[u8], codepage: u32) -> String {
    let mut name_raw = raw[0..8].to_vec();
    if name_raw[0] == 0xE5 {
        name_raw[0] = b'_';
    } else if name_raw[0] == 0x05 {
        // Stands for a real first byte of 0xE5, which would read as "deleted".
        name_raw[0] = 0xE5;
    }
    let part = |bytes: &[u8], lower: bool| {
        let text = oem_to_string(bytes, codepage).trim_end().to_string();
        if lower {
            text.replace('İ', "i").to_lowercase()
        } else {
            text
        }
    };
    let stem = part(&name_raw, raw[12] & 0x08 != 0);
    let ext = part(&raw[8..11], raw[12] & 0x10 != 0);
    if ext.is_empty() {
        stem
    } else {
        format!("{}.{}", stem, ext)
    }
}

/// Checksum of an 8.3 name that every LFN entry of that file stores at byte 13.
fn sfn_checksum(name: &[u8]) -> u8 {
    name[..11]
        .iter()
        .fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// Whether LFN entries with checksum `chk` belong to the 8.3 entry `sfn`. A deleted
/// entry's first byte was replaced by 0xE5. A long name that starts with a plain
/// letter or digit (`start`) tells what it was; otherwise any is tried.
fn lfn_belongs_to(sfn: &[u8], chk: u8, start: Option<u16>) -> bool {
    if sfn[0] != 0xE5 {
        return sfn_checksum(sfn) == chk;
    }
    let mut name = [0u8; 11];
    name.copy_from_slice(&sfn[..11]);
    let known = start
        .and_then(|c| u8::try_from(c).ok())
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.to_ascii_uppercase());
    known.map_or(0x20..=0xFF, |b| b..=b).any(|b| {
        name[0] = b;
        sfn_checksum(&name) == chk
    })
}

fn lfn_chunk_chars(entry: &[u8]) -> Vec<u16> {
    let mut chars = Vec::with_capacity(13);
    for off in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
        let code = u16::from_le_bytes([entry[off], entry[off + 1]]);
        if code == 0x0000 || code == 0xFFFF {
            break;
        }
        chars.push(code);
    }
    chars
}

/// The 8.3 entries of a FAT folder up to its end marker, each with its name:
/// the long name written for it when there is one, else the 8.3 name. Long-name
/// pieces, volume labels and the `.` / `..` entries are left out.
pub(crate) fn fat_dir_entries(dir_bytes: &[u8]) -> Vec<(&[u8; 32], String)> {
    let mut out = Vec::new();
    // LFN pieces seen so far and the 8.3-name checksum they all carry.
    let mut lfn_parts: Vec<Vec<u16>> = Vec::new();
    let mut lfn_chk: Option<u8> = None;
    for e in dir_bytes.as_chunks::<32>().0 {
        if e[0] == 0x00 {
            break;
        }
        let attr = e[11];
        // LFN entry (either active 0x01..0x54 or deleted 0xE5 with attr 0x0F)
        if attr == 0x0F && e[12] == 0x00 && e[26] == 0x00 && e[27] == 0x00 {
            // A new sequence (or a checksum change) drops leftovers of another file.
            let starts = e[0] != 0xE5 && e[0] & 0x40 != 0;
            if starts || lfn_chk != Some(e[13]) {
                lfn_parts.clear();
                lfn_chk = Some(e[13]);
            }
            lfn_parts.push(lfn_chunk_chars(e));
            continue;
        }
        // Skip volume labels
        if (attr & 0x08) != 0 {
            lfn_parts.clear();
            lfn_chk = None;
            continue;
        }
        // Only use the long name if it was written for this 8.3 entry; otherwise
        // it is a leftover of an older file whose slot was reused.
        let start = lfn_parts.last().and_then(|p| p.first()).copied();
        if lfn_chk.is_some_and(|chk| !lfn_belongs_to(e, chk, start)) {
            lfn_parts.clear();
        }
        lfn_chk = None;
        let name = if !lfn_parts.is_empty() {
            let mut all_u16 = Vec::new();
            for part in lfn_parts.iter().rev() {
                all_u16.extend_from_slice(part);
            }
            lfn_parts.clear();
            let s = String::from_utf16_lossy(&all_u16);
            if s.is_empty() {
                decode_sfn(e)
            } else {
                s
            }
        } else {
            decode_sfn(e)
        };
        if name == "." || name == ".." || name.is_empty() {
            continue;
        }
        out.push((e, name));
    }
    out
}

/// Scan a FAT32 volume for deleted files.
pub fn scan_fat32(
    dev: &Arc<dyn BlockDevice>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_fat32_ex(dev, false, cancel, progress_cb)
}

/// Whether `b` is a usable FAT32 boot sector (BPB with a FAT32 FAT size).
fn fat32_boot_ok(b: &[u8]) -> bool {
    if b.len() < 512 {
        return false;
    }
    let bps = u16::from_le_bytes([b[11], b[12]]);
    let fat_sz32 = u32::from_le_bytes([b[36], b[37], b[38], b[39]]);
    bps.is_power_of_two()
        && bps >= 512
        && b[13] != 0
        && fat_sz32 != 0
        && (&b[82..90] == b"FAT32   " || b[510..512] == [0x55, 0xAA])
}

/// Scan a FAT32 volume; `include_existing` also lists files that are not
/// deleted. A damaged boot sector is read from the backup at sector 6, which
/// also turns `include_existing` on.
pub fn scan_fat32_ex(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_fat32_dirs(dev, include_existing, cancel, progress_cb, &mut Vec::new())
}

/// [`scan_fat32_ex`] that also notes the byte range of every folder cluster
/// it read in `dirs`.
fn scan_fat32_dirs(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
    dirs: &mut Vec<(u64, u64)>,
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let (boot, boot_from_backup) =
        crate::core::device::read_boot_sector(dev.as_ref(), FileSystemKind::Fat32, &fat32_boot_ok)?;
    let include_existing = include_existing || boot_from_backup;
    if boot.len() < 512 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "FAT32 boot too short",
        ));
    }
    let bytes_per_sec = u16::from_le_bytes([boot[11], boot[12]]) as u64;
    let spc = (boot[13] as u64).max(1);
    let reserved = u16::from_le_bytes([boot[14], boot[15]]) as u64;
    let num_fats = (boot[16] as u64).max(1);
    let fat_sz32 = u32::from_le_bytes(boot[36..40].try_into().unwrap()) as u64;
    let root_clus = u32::from_le_bytes(boot[44..48].try_into().unwrap());
    let total_secs = {
        let s16 = u16::from_le_bytes([boot[19], boot[20]]) as u64;
        if s16 != 0 {
            s16
        } else {
            u32::from_le_bytes(boot[32..36].try_into().unwrap()) as u64
        }
    };
    if !bytes_per_sec.is_power_of_two() || bytes_per_sec < 512 || fat_sz32 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid FAT32 BPB",
        ));
    }

    let cluster_size = bytes_per_sec * spc;
    let fat_offset = reserved * bytes_per_sec;
    let data_offset = (reserved + num_fats * fat_sz32) * bytes_per_sec;
    let data_secs = total_secs.saturating_sub(reserved + num_fats * fat_sz32);
    let cluster_count = (data_secs / spc).min(MAX_FAT32_CLUSTERS);
    let cluster_count = on_device(dev.as_ref(), cluster_count, cluster_size);

    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    if boot_from_backup {
        warnings.push("FAT32 boot sector is damaged; used its backup copy (sector 6).".to_string());
    }
    let machine_offset = crate::core::types::local_utc_offset_secs();
    let mut visited_dirs: HashSet<u32> = HashSet::new();
    let mut queue: Vec<(u32, bool, String)> = vec![(root_clus, false, String::new())];
    // Deleted folders come last: the space of one can hold a live folder now.
    let mut gone_dirs = Vec::new();
    let mut next_id = 1u64;
    let mut starts: HashSet<u32> = HashSet::new();
    let mut unplaced = Vec::new();

    while let Some((dir_clus, parent_deleted, prefix)) = queue.pop().or_else(|| gone_dirs.pop()) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if dir_clus < 2 || (dir_clus as u64) >= cluster_count + 2 || !visited_dirs.insert(dir_clus)
        {
            continue;
        }
        let chain = follow_fat32_chain(dev.as_ref(), fat_offset, dir_clus, cluster_count, 512);
        let dir_clusters = if chain.is_empty() {
            vec![dir_clus]
        } else {
            chain
        };

        let mut dir_bytes = Vec::new();
        for c in dir_clusters {
            let off = data_offset + ((c - 2) as u64) * cluster_size;
            dirs.push((off, off + cluster_size));
            if let Ok(mut b) = dev.read_at(off, cluster_size as usize) {
                dir_bytes.append(&mut b);
            }
        }

        for (e, name) in fat_dir_entries(&dir_bytes) {
            let attr = e[11];
            let is_deleted = e[0] == 0xE5 || parent_deleted;
            let clus_hi = u16::from_le_bytes([e[20], e[21]]) as u32;
            let clus_lo = u16::from_le_bytes([e[26], e[27]]) as u32;
            let first_cluster = (clus_hi << 16) | clus_lo;
            let file_size = u32::from_le_bytes(e[28..32].try_into().unwrap()) as u64;
            let mod_time = u16::from_le_bytes([e[22], e[23]]);
            let mod_date = u16::from_le_bytes([e[24], e[25]]);
            let modified_unix =
                local_to_utc(dos_time_to_unix(mod_date, mod_time), None, machine_offset);
            let is_dir = (attr & 0x10) != 0;
            starts.insert(first_cluster);

            let rel_path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{}/{}", prefix, name)
            };

            if is_dir {
                if first_cluster >= 2 {
                    let list = if is_deleted {
                        &mut gone_dirs
                    } else {
                        &mut queue
                    };
                    list.push((first_cluster, is_deleted, rel_path));
                }
            } else if is_deleted || include_existing {
                let ext = name
                    .rsplit('.')
                    .next()
                    .filter(|x| *x != name)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let (health, payload) = build_fat_payload(
                    dev.as_ref(),
                    FatLinks::new(dev.as_ref(), fat_offset),
                    data_offset,
                    cluster_size,
                    cluster_count,
                    first_cluster,
                    file_size,
                    false,
                    None,
                    !is_deleted,
                    // FAT32 clears a deleted file's FAT links; a non-zero entry means reuse.
                    &|chain: &[u32]| fat32_any_in_use(dev.as_ref(), fat_offset, chain),
                );
                if is_deleted && file_size > cluster_size {
                    unplaced.push(entries.len());
                }
                entries.push(RecoveredEntry {
                    id: next_id,
                    rel_path,
                    category: FileCategory::from_ext(&ext),
                    ext,
                    size: file_size,
                    modified_unix,
                    fs_kind: FileSystemKind::Fat32,
                    health,
                    source: EntrySource::Fat32(first_cluster),
                    payload,
                });
                next_id += 1;
            }
        }

        progress_cb(ScanEvent::Progress {
            stage: "FAT32".to_string(),
            fraction: 0.5,
            found_count: entries.len(),
            detail: format!("{} dirs", visited_dirs.len()),
        });
    }

    let volume = Volume {
        dev: dev.as_ref(),
        base: data_offset,
        cluster: cluster_size,
        count: cluster_count,
        in_use: &|off, _| {
            let c = (off - data_offset) / cluster_size + 2;
            fat32_any_in_use(dev.as_ref(), fat_offset, &[c as u32])
        },
        starts: &starts,
    };
    stitch_videos(
        &volume,
        &mut entries,
        &unplaced,
        QUICK_STITCH,
        cancel,
        progress_cb,
    );

    if entries.is_empty() {
        warnings.push("No deleted FAT32 directory entries found; try Deep Carving.".to_string());
    }
    Ok((entries, warnings))
}

#[allow(clippy::too_many_arguments)]
fn build_fat_payload(
    dev: &dyn BlockDevice,
    links: FatLinks,
    heap_offset: u64,
    cluster_size: u64,
    cluster_count: u64,
    first_cluster: u32,
    file_size: u64,
    assume_contiguous: bool,
    gone: Option<GoneChain>,
    existing: bool,
    any_in_use: &dyn Fn(&[u32]) -> bool,
) -> (FileHealth, FilePayload) {
    if file_size == 0 {
        return (FileHealth::ZeroByte, FilePayload::Empty);
    }
    if first_cluster < 2 || (first_cluster as u64) >= cluster_count + 2 {
        return (FileHealth::PartialOrCorrupted, FilePayload::Empty);
    }
    let needed_clusters = clusters_for(file_size, cluster_size, cluster_count);
    let whole = gone.as_ref().is_none_or(|g| g.whole);
    let chain = if let Some(gone) = gone {
        gone.clusters
    } else if assume_contiguous {
        run_of(first_cluster, needed_clusters, cluster_count)
    } else {
        let fat_chain = follow_chain(links, first_cluster, cluster_count, needed_clusters);
        if fat_chain.len() >= needed_clusters || existing {
            // A live file's FAT chain is authoritative, even when it is short.
            fat_chain
        } else {
            // Deleted FAT32 entries normally have FAT links cleared to 0; assume contiguous from first_cluster.
            run_of(first_cluster, needed_clusters, cluster_count)
        }
    };

    let runs = clusters_to_byte_runs(&chain, heap_offset, cluster_size);
    if existing {
        // Not deleted: its clusters are its own, so no reuse / TRIM guessing.
        let health = if chain.len() < needed_clusters {
            FileHealth::PartialOrCorrupted
        } else {
            FileHealth::Existing
        };
        let payload = FilePayload::Extents {
            runs,
            unit_bytes: 1,
            file_size,
            compressed: false,
            compression_unit_bytes: 0,
        };
        return (health, payload);
    }
    let peek = if let Some((Some(off), _)) = runs.first() {
        dev.read_at(*off, (file_size as usize).min(4096))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // A deleted file's clusters are free; any that are in use again now hold
    // another file's data.
    let reused = any_in_use(&chain);
    let health = if runs.is_empty() {
        FileHealth::PartialOrCorrupted
    } else if reused {
        FileHealth::Overwritten
    } else if !peek.is_empty() && peek.iter().all(|&b| b == 0) {
        FileHealth::LikelyTrimmedZero
    } else if chain.len() < needed_clusters || !whole {
        FileHealth::PartialOrCorrupted
    } else {
        FileHealth::Intact
    };

    (
        health,
        FilePayload::Extents {
            runs,
            unit_bytes: 1,
            file_size,
            compressed: false,
            compression_unit_bytes: 0,
        },
    )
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

    const EXFAT_PAYLOAD: &[u8] = b"\xFF\xD8\xFF\xE0exfat-photo-data";

    /// exFAT image with a deleted "photo.jpg" at cluster 5. `bitmap` adds an
    /// allocation bitmap (entry 0x81, stored at cluster 10) with that first byte.
    fn exfat_image(bitmap: Option<u8>) -> Vec<u8> {
        let sector = 512usize;
        let cluster = 4096usize;
        let mut img = vec![0u8; 32 * cluster];
        img[3..11].copy_from_slice(b"EXFAT   ");
        img[80..84].copy_from_slice(&4u32.to_le_bytes()); // fat_offset=4 sectors
        img[84..88].copy_from_slice(&4u32.to_le_bytes());
        img[88..92].copy_from_slice(&16u32.to_le_bytes()); // heap at 16 sectors = 8192
        img[92..96].copy_from_slice(&28u32.to_le_bytes()); // cluster_count
        img[96..100].copy_from_slice(&2u32.to_le_bytes()); // root at cluster 2
        img[108] = 9; // 512B
        img[109] = 3; // 4096B

        let heap = 16 * sector;
        let clus5_off = heap + (5 - 2) * cluster;
        img[clus5_off..clus5_off + EXFAT_PAYLOAD.len()].copy_from_slice(EXFAT_PAYLOAD);

        // Entry 0: 0x05 deleted File
        img[heap] = 0x05;
        img[heap + 1] = 2;
        // Entry 1: 0x40 deleted StreamExt
        let s = heap + 32;
        img[s] = 0x40;
        img[s + 1] = 0x02; // NoFatChain
        img[s + 3] = 9; // "photo.jpg".len()
        img[s + 8..s + 16].copy_from_slice(&(EXFAT_PAYLOAD.len() as u64).to_le_bytes());
        img[s + 20..s + 24].copy_from_slice(&5u32.to_le_bytes());
        img[s + 24..s + 32].copy_from_slice(&(EXFAT_PAYLOAD.len() as u64).to_le_bytes());
        // Entry 2: 0x41 deleted Name
        let n = heap + 64;
        img[n] = 0x41;
        for (i, u) in "photo.jpg".encode_utf16().enumerate() {
            img[n + 2 + i * 2..n + 2 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }

        if let Some(first_byte) = bitmap {
            // Entry 3: allocation bitmap at cluster 10, 4 bytes (28 clusters).
            let b = heap + 96;
            img[b] = 0x81;
            img[b + 20..b + 24].copy_from_slice(&10u32.to_le_bytes());
            img[b + 24..b + 32].copy_from_slice(&4u64.to_le_bytes());
            let bm = heap + (10 - 2) * cluster;
            img[bm] = first_byte;
        }
        img
    }

    fn scan_exfat_image(img: Vec<u8>) -> (Vec<RecoveredEntry>, Arc<dyn BlockDevice>) {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
        let (entries, _) = scan_exfat(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        (entries, dev)
    }

    #[test]
    fn test_exfat_deleted_file_recovery() {
        let (entries, dev) = scan_exfat_image(exfat_image(None));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel_path, "photo.jpg");
        assert_eq!(entries[0].health, FileHealth::Intact);
        assert_eq!(entries[0].size, EXFAT_PAYLOAD.len() as u64);
        let recovered =
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1024).unwrap();
        assert_eq!(recovered, EXFAT_PAYLOAD);
    }

    #[test]
    fn test_exfat_bitmap_marks_reused_clusters_as_overwritten() {
        // Bits: cluster 2 (root) = bit 0. Cluster 5 = bit 3.
        let (free, _) = scan_exfat_image(exfat_image(Some(0b0000_0001)));
        assert_eq!(free[0].health, FileHealth::Intact);

        let (reused, _) = scan_exfat_image(exfat_image(Some(0b0000_1001)));
        assert_eq!(reused[0].health, FileHealth::Overwritten);
    }

    #[test]
    fn deleted_exfat_files_never_written_to_the_end_are_not_called_intact() {
        let mut img = exfat_image(None);
        let written = 16 * 512 + 32 + 8;
        img[written..written + 8].copy_from_slice(&3u64.to_le_bytes());
        let (entries, _) = scan_exfat_image(img);
        assert_eq!(entries[0].health, FileHealth::PartialOrCorrupted);
    }

    /// `exfat_image` whose deleted file is two and a half clusters, stored in
    /// clusters 5, 9 and 7 as its FAT `links` say.
    fn exfat_image_in_pieces(links: &[(u32, u32)], bitmap: u8) -> Vec<u8> {
        let mut img = exfat_image(Some(bitmap));
        let heap = 16 * 512;
        img[heap + 33] = 0x01; // the FAT is needed
        img[heap + 40..heap + 48].copy_from_slice(&10_240u64.to_le_bytes());
        img[heap + 56..heap + 64].copy_from_slice(&10_240u64.to_le_bytes());
        for (cluster, fill) in [(5usize, 0x55u8), (9, 0x99), (7, 0x77)] {
            img[heap + (cluster - 2) * 4096..heap + (cluster - 1) * 4096].fill(fill);
        }
        for &(c, next) in links {
            let at = 4 * 512 + c as usize * 4;
            img[at..at + 4].copy_from_slice(&next.to_le_bytes());
        }
        img
    }

    #[test]
    fn deleted_exfat_files_in_pieces_follow_their_fat_links() {
        // Deleting a file on exFAT only clears its bits in the bitmap.
        let links = [(5, 9), (9, 7), (7, 0xFFFF_FFFF)];
        let (entries, dev) = scan_exfat_image(exfat_image_in_pieces(&links, 0b1));
        assert_eq!(entries[0].health, FileHealth::Intact);
        let bytes =
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1 << 20).unwrap();
        let mut want = vec![0x55; 4096];
        want.extend([0x99; 4096]);
        want.extend([0x77; 2048]);
        assert_eq!(bytes, want);
    }

    #[test]
    fn deleted_exfat_files_with_doubtful_links_are_not_called_intact() {
        for links in [
            // Wiped.
            &[][..],
            // Cut short.
            &[(5, 9)],
            // A shorter file's chain, and a longer one's.
            &[(5, 0xFFFF_FFFF)],
            &[(5, 9), (9, 7), (7, 8)],
            // A loop, and a link out of the volume.
            &[(5, 9), (9, 5)],
            &[(5, 900), (9, 7)],
        ] {
            let (entries, _) = scan_exfat_image(exfat_image_in_pieces(links, 0b1));
            assert_eq!(
                entries[0].health,
                FileHealth::PartialOrCorrupted,
                "{links:?}"
            );
        }
        // Cluster 9 belongs to another file now.
        let links = [(5, 9), (9, 7), (7, 0xFFFF_FFFF)];
        let (entries, _) = scan_exfat_image(exfat_image_in_pieces(&links, 0b1000_0001));
        assert_eq!(entries[0].health, FileHealth::Overwritten);
    }

    #[test]
    fn exfat_links_have_32_bits_and_fat32_links_28() {
        let links = [5u32, 0x1000_0005, 0x0FFF_FFFF, 0xFFFF_FFF8, 0xFFFF_FFF7];
        let dev = MemDev(links.iter().flat_map(|l| l.to_le_bytes()).collect());
        let all = |mut l: FatLinks| -> Vec<u32> { (0..5).map(|c| l.get(c).unwrap()).collect() };
        assert_eq!(
            all(FatLinks::exfat(&dev, 0)),
            [5, 0x1000_0005, 0x0FFF_FFFF, END_OF_CHAIN, 0xFFFF_FFF7]
        );
        assert_eq!(
            all(FatLinks::new(&dev, 0)),
            [5, 5, END_OF_CHAIN, END_OF_CHAIN, 0x0FFF_FFF7]
        );
    }

    #[test]
    fn exfat_files_with_nonsense_sizes_are_cut_at_the_volume() {
        for (size, contiguous) in [(u64::MAX, 2u8), (u64::MAX - 5000, 0), (1 << 62, 2)] {
            let mut img = exfat_image(Some(1));
            // The volume says it is far bigger than the device, too.
            img[92..96].copy_from_slice(&u32::MAX.to_le_bytes());
            let s = 16 * 512 + 32;
            img[s + 1] = contiguous;
            for at in [8, 24] {
                img[s + at..s + at + 8].copy_from_slice(&size.to_le_bytes());
            }
            let (entries, _) = scan_exfat_image(img);
            assert_eq!(entries[0].health, FileHealth::PartialOrCorrupted);
        }
    }

    /// An exFAT entry set of three entries with a short name.
    fn exfat_set(name: &str, attr: u8, first: u32, len: u64, live: bool) -> [u8; 96] {
        let mut e = [0u8; 96];
        let bit = if live { 0x80 } else { 0 };
        (e[0], e[1], e[4]) = (0x05 | bit, 2, attr);
        (e[32], e[33], e[35]) = (0x40 | bit, 2, name.len() as u8);
        e[40..48].copy_from_slice(&len.to_le_bytes());
        e[52..56].copy_from_slice(&first.to_le_bytes());
        e[56..64].copy_from_slice(&len.to_le_bytes());
        e[64] = 0x41 | bit;
        for (i, c) in name.bytes().enumerate() {
            e[66 + i * 2] = c;
        }
        e
    }

    #[test]
    fn exfat_live_folders_are_not_taken_for_the_deleted_ones_before_them() {
        let mut img = exfat_image(None);
        let heap = 16 * 512;
        // Listed last, and so looked at first: a deleted folder at the same place.
        for (i, (name, live)) in [("live", true), ("gone", false)].into_iter().enumerate() {
            let at = heap + i * 96;
            img[at..at + 96].copy_from_slice(&exfat_set(name, 0x10, 6, 4096, live));
        }
        let sub = heap + 4 * 4096;
        img[sub..sub + 96].copy_from_slice(&exfat_set("a.txt", 0x20, 7, 5, false));
        img[sub + 96..sub + 192].copy_from_slice(&exfat_set("b.txt", 0x20, 8, 5, true));
        let (entries, _) = scan_exfat_image(img);
        let paths: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(paths, ["live/a.txt"]);
    }

    #[test]
    fn exfat_sets_written_into_a_deleted_longer_one_are_found() {
        let mut img = exfat_image(None);
        let heap = 16 * 512;
        // Six entries long once; the last three hold another set now.
        img[heap..heap + 96].copy_from_slice(&exfat_set("long.txt", 0x20, 9, 5, false));
        img[heap + 1] = 5;
        img[heap + 96..heap + 192].copy_from_slice(&exfat_set("new.txt", 0x20, 7, 5, false));
        let (entries, _) = scan_exfat_image(img);
        let paths: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(paths, ["long.txt", "new.txt"]);
    }

    #[test]
    fn an_exfat_bitmap_that_is_cut_off_is_not_used() {
        let mut img = exfat_image(Some(1));
        let dev = MemDev(img.clone());
        assert!(exfat_allocation(&dev).is_some());
        // The bitmap is in cluster 10.
        img.truncate(16 * 512 + 8 * 4096 + 2);
        assert!(exfat_allocation(&MemDev(img)).is_none());
    }

    #[test]
    fn allocation_of_damaged_volumes_is_refused() {
        // Damaged and without a backup: no sector or cluster size to go by.
        for img in [
            vec![0u8; 64 * 512],
            vec![0xFF; 64 * 512],
            vec![0; 39],
            vec![],
        ] {
            assert!(fat32_allocation(&MemDev(img.clone())).is_none());
            assert!(exfat_allocation(&MemDev(img)).is_none());
        }
        // An image that ends in the middle of an entry of its FAT.
        let mut img = fat32_with_backup_boot();
        img.truncate(8 * 512 + 42);
        assert!(fat32_allocation(&MemDev(img)).is_some());
    }

    #[test]
    fn fat_local_times_are_converted_to_utc() {
        let local = 1_592_222_400; // 2020-06-15 12:00 as written on the disk
                                   // FAT32 / exFAT without a recorded zone: this machine's offset (here +3 h).
        assert_eq!(local_to_utc(local, None, 3 * 3600), local - 3 * 3600);
        assert_eq!(local_to_utc(local, Some(0x00), 3 * 3600), local - 3 * 3600);
        // exFAT recorded UTC+3 (12 x 15 min) and UTC-5 (-20 x 15 min, 7-bit two's complement).
        assert_eq!(local_to_utc(local, Some(0x80 | 12), 0), local - 3 * 3600);
        assert_eq!(local_to_utc(local, Some(0x80 | 0x6C), 0), local + 5 * 3600);
        // Unknown date stays unknown.
        assert_eq!(local_to_utc(0, None, 3600), 0);
    }

    const FAT32_MSG: &[u8] = b"FAT32 LFN OK";

    /// FAT32 image with a deleted LFN file "TatildeCekim.txt" at cluster 4.
    /// `reused` puts an end-of-chain marker in cluster 4's FAT entry, as if a
    /// new file had taken that cluster.
    fn fat32_image(reused: bool) -> Vec<u8> {
        let sector = 512usize;
        let cluster = 512usize; // 1 sector/cluster for compact test
        let mut img = vec![0u8; 64 * cluster];
        img[11..13].copy_from_slice(&512u16.to_le_bytes());
        img[13] = 1;
        img[14..16].copy_from_slice(&2u16.to_le_bytes()); // reserved = 2
        img[16] = 1; // 1 FAT
        img[32..36].copy_from_slice(&64u32.to_le_bytes()); // total sectors
        img[36..40].copy_from_slice(&2u32.to_le_bytes()); // fat_sz32 = 2
        img[44..48].copy_from_slice(&2u32.to_le_bytes()); // root_cluster = 2
        img[82..90].copy_from_slice(b"FAT32   ");

        let data_off = (2 + 2) * sector;
        let clus4 = data_off + (4 - 2) * cluster;
        img[clus4..clus4 + FAT32_MSG.len()].copy_from_slice(FAT32_MSG);

        // LFN part 2 ("im.txt") at entry 0, deleted 0xE5
        let mut e0 = [0xFFu8; 32];
        e0[0] = 0xE5;
        e0[11] = 0x0F;
        e0[12] = 0;
        e0[26] = 0;
        e0[27] = 0;
        let chk = sfn_checksum(b"TATILDE~TXT");
        e0[13] = chk;
        let p2: Vec<u16> = "im.txt\0".encode_utf16().collect();
        let offs = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (i, &u) in p2.iter().enumerate() {
            e0[offs[i]..offs[i] + 2].copy_from_slice(&u.to_le_bytes());
        }
        img[data_off..data_off + 32].copy_from_slice(&e0);

        // LFN part 1 ("TatildeCek") at entry 1, deleted 0xE5
        let mut e1 = [0xFFu8; 32];
        e1[0] = 0xE5;
        e1[11] = 0x0F;
        e1[12] = 0;
        e1[26] = 0;
        e1[27] = 0;
        e1[13] = chk;
        let p1: Vec<u16> = "TatildeCek\0".encode_utf16().collect();
        for (i, &u) in p1.iter().enumerate() {
            e1[offs[i]..offs[i] + 2].copy_from_slice(&u.to_le_bytes());
        }
        img[data_off + 32..data_off + 64].copy_from_slice(&e1);

        // SFN deleted entry at entry 2
        let mut sfn = [0u8; 32];
        sfn[0..11].copy_from_slice(b"\xE5ATILDE~TXT");
        sfn[11] = 0x20;
        sfn[26..28].copy_from_slice(&4u16.to_le_bytes()); // cluster 4
        sfn[28..32].copy_from_slice(&(FAT32_MSG.len() as u32).to_le_bytes());
        img[data_off + 64..data_off + 96].copy_from_slice(&sfn);

        if reused {
            let fat_off = 2 * sector; // reserved sectors
            img[fat_off + 4 * 4..fat_off + 4 * 4 + 4]
                .copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        }
        img
    }

    fn scan_fat32_image(img: Vec<u8>) -> (Vec<RecoveredEntry>, Arc<dyn BlockDevice>) {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
        let (entries, _) = scan_fat32(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        (entries, dev)
    }

    #[test]
    fn test_fat32_deleted_lfn_file_recovery() {
        let (entries, dev) = scan_fat32_image(fat32_image(false));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel_path, "TatildeCekim.txt");
        assert_eq!(entries[0].size, FAT32_MSG.len() as u64);
        assert_eq!(entries[0].health, FileHealth::Intact);
        let recovered =
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1024).unwrap();
        assert_eq!(recovered, FAT32_MSG);
    }

    #[test]
    fn short_names_keep_lower_case_and_oem_letters() {
        let sfn = |name: &[u8; 11], flags: u8| {
            let mut e = [0u8; 32];
            e[..11].copy_from_slice(name);
            e[12] = flags;
            e
        };
        assert_eq!(decode_sfn_in(&sfn(b"NOTES   TXT", 0x18), 437), "notes.txt");
        assert_eq!(decode_sfn_in(&sfn(b"NOTES   TXT", 0x08), 437), "notes.TXT");
        assert_eq!(decode_sfn_in(&sfn(b"SRC        ", 0x08), 437), "src");
        assert_eq!(
            decode_sfn_in(&sfn(b"\xE5_FOTO_6JPG", 0x18), 437),
            "__foto_6.jpg"
        );
        // 0x80 is Ç in both code pages; 857 is what a Turkish Windows writes.
        let turkish = sfn(b"\x80EKIRDEK   ", 0x08);
        assert_eq!(decode_sfn_in(&turkish, 437), "çekirdek");
        #[cfg(windows)]
        assert_eq!(decode_sfn_in(&sfn(b"\x9EEHIR      ", 0), 857), "ŞEHIR");
    }

    #[test]
    fn lfn_checksum_matches_only_its_own_short_name() {
        let chk = sfn_checksum(b"TATILDE~TXT");
        assert!(lfn_belongs_to(b"TATILDE~TXT", chk, None));
        assert!(!lfn_belongs_to(b"OTHER   TXT", chk, None));
        // Deleted: first byte is 0xE5, the original 'T' is found again.
        assert!(lfn_belongs_to(b"\xE5ATILDE~TXT", chk, None));
        // Most other long names' checksums fit some first byte; the first
        // letter of the long name tells them apart.
        let t = Some(u16::from(b't'));
        assert!(lfn_belongs_to(b"\xE5ATILDE~TXT", chk, t));
        assert!(!lfn_belongs_to(
            b"\xE5ATILDE~TXT",
            chk,
            Some(u16::from(b'k'))
        ));
        // Letters that 8.3 names can't hold the same way say nothing.
        assert!(lfn_belongs_to(b"\xE5ATILDE~TXT", chk, Some(0x15E)));
    }

    #[test]
    fn test_fat32_reused_cluster_is_overwritten() {
        let (entries, _) = scan_fat32_image(fat32_image(true));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].health, FileHealth::Overwritten);
    }

    /// FAT32 volume laid out like a real one: 8 reserved sectors (boot at 0,
    /// backup boot at 6), one FAT, a live "LIVE.TXT" and a deleted "_ONE.TXT".
    fn fat32_with_backup_boot() -> Vec<u8> {
        let sector = 512usize;
        let mut img = vec![0u8; 64 * sector];
        img[11..13].copy_from_slice(&512u16.to_le_bytes());
        img[13] = 1;
        img[14..16].copy_from_slice(&8u16.to_le_bytes()); // reserved
        img[16] = 1;
        img[32..36].copy_from_slice(&64u32.to_le_bytes());
        img[36..40].copy_from_slice(&1u32.to_le_bytes());
        img[44..48].copy_from_slice(&2u32.to_le_bytes());
        img[50..52].copy_from_slice(&6u16.to_le_bytes()); // backup boot sector
        img[82..90].copy_from_slice(b"FAT32   ");
        img[510] = 0x55;
        img[511] = 0xAA;
        let boot = img[..512].to_vec();
        img[6 * sector..7 * sector].copy_from_slice(&boot);

        let fat = 8 * sector;
        let data = 9 * sector;
        let cluster = |c: usize| data + (c - 2) * sector;
        for c in [2usize, 5] {
            img[fat + c * 4..fat + c * 4 + 4].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        }
        img[cluster(5)..cluster(5) + 4].copy_from_slice(b"live");
        img[cluster(7)..cluster(7) + 4].copy_from_slice(b"gone");
        let entry = |name: &[u8; 11], first: u16, size: u32| {
            let mut e = [0u8; 32];
            e[..11].copy_from_slice(name);
            e[11] = 0x20;
            e[26..28].copy_from_slice(&first.to_le_bytes());
            e[28..32].copy_from_slice(&size.to_le_bytes());
            e
        };
        let root = cluster(2);
        img[root..root + 32].copy_from_slice(&entry(b"LIVE    TXT", 5, 4));
        img[root + 32..root + 64].copy_from_slice(&entry(b"\xE5ONE    TXT", 7, 4));
        img
    }

    #[test]
    fn fat32_lists_existing_files_and_uses_backup_boot_sector() {
        let scan = |img: Vec<u8>, existing: bool| {
            let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
            scan_fat32_ex(&dev, existing, &AtomicBool::new(false), &mut |_| {}).unwrap()
        };
        let (deleted, _) = scan(fat32_with_backup_boot(), false);
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].name(), "_ONE.TXT");

        let (all, _) = scan(fat32_with_backup_boot(), true);
        let live = all
            .iter()
            .find(|e| e.name() == "LIVE.TXT")
            .expect("live file");
        assert_eq!(live.health, FileHealth::Existing);

        // Boot sector wiped: the backup at sector 6 is used, live files included.
        let mut wiped = fat32_with_backup_boot();
        wiped[..512].fill(0);
        let (entries, warnings) = scan(wiped.clone(), false);
        assert!(
            warnings.iter().any(|w| w.contains("backup")),
            "{:?}",
            warnings
        );
        assert_eq!(entries.len(), 2);
        let dev = MemDev(wiped);
        let live = entries.iter().find(|e| e.name() == "LIVE.TXT").unwrap();
        assert_eq!(
            crate::core::recover::read_entry_bytes(&dev, live, 64).unwrap(),
            b"live"
        );
    }
}
