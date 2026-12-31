use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::core::types::{format_bytes, BusKind, DeviceInfo, FileSystemKind};

/// Abstract read-only random-access block device (raw volume, physical disk, partition slice, or `.img` file).
pub trait BlockDevice: Send + Sync {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>>;
    fn total_size(&self) -> u64;
    fn sector_size(&self) -> u32;

    /// Number of sectors that could not be read and were returned as zeros so far.
    /// Wrappers forward this; only [`ResilientDevice`] ever reports a non-zero value.
    fn unreadable_sectors(&self) -> u64 {
        0
    }

    /// Sequential readers worth running at once: more than one on a
    /// solid-state drive, where a single one cannot keep the scan busy.
    fn parallel_readers(&self) -> usize {
        1
    }
}

/// Keeps going over bad sectors instead of failing the whole read.
///
/// A failed read is split in halves and retried until a single sector is left;
/// sectors that still fail are returned as zeros and counted. Errors that mean
/// "you may not read this at all" (permission, missing device) are passed through
/// unchanged so the user still sees them.
pub struct ResilientDevice {
    inner: Arc<dyn BlockDevice>,
    bad_sectors: std::sync::atomic::AtomicU64,
}

impl ResilientDevice {
    pub fn new(inner: Arc<dyn BlockDevice>) -> Self {
        Self {
            inner,
            bad_sectors: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn is_fatal(e: &io::Error) -> bool {
        matches!(
            e.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
        )
    }

    /// Reads `len` bytes at `offset` into `out`, splitting around failures.
    /// Returns `false` once the device reports end-of-data (short read).
    fn read_split(&self, offset: u64, len: usize, out: &mut Vec<u8>) -> io::Result<bool> {
        match self.inner.read_at(offset, len) {
            Ok(buf) => {
                let complete = buf.len() == len;
                out.extend_from_slice(&buf);
                Ok(complete)
            }
            Err(e) if Self::is_fatal(&e) => Err(e),
            Err(_) => {
                let sector = self.inner.sector_size().max(512) as usize;
                if len <= sector {
                    out.resize(out.len() + len, 0);
                    self.bad_sectors
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return Ok(true);
                }
                let half = ((len / 2) / sector).max(1) * sector;
                if !self.read_split(offset, half, out)? {
                    return Ok(false);
                }
                self.read_split(offset + half as u64, len - half, out)
            }
        }
    }
}

impl BlockDevice for ResilientDevice {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        self.read_split(offset, len, &mut out)?;
        Ok(out)
    }

    fn total_size(&self) -> u64 {
        self.inner.total_size()
    }

    fn sector_size(&self) -> u32 {
        self.inner.sector_size()
    }

    fn unreadable_sectors(&self) -> u64 {
        self.bad_sectors.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn parallel_readers(&self) -> usize {
        self.inner.parallel_readers()
    }
}

/// Partition / byte-range view over an underlying `BlockDevice`.
pub struct SliceBlockDevice {
    inner: Arc<dyn BlockDevice>,
    base_offset: u64,
    length: u64,
}

impl SliceBlockDevice {
    pub fn new(inner: Arc<dyn BlockDevice>, base_offset: u64, length: u64) -> Self {
        let clamped_len = length.min(inner.total_size().saturating_sub(base_offset));
        Self {
            inner,
            base_offset,
            length: clamped_len,
        }
    }
}

impl BlockDevice for SliceBlockDevice {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        if offset >= self.length || len == 0 {
            return Ok(Vec::new());
        }
        let available = (self.length - offset) as usize;
        let to_read = len.min(available);
        self.inner.read_at(self.base_offset + offset, to_read)
    }

    fn total_size(&self) -> u64 {
        self.length
    }

    fn sector_size(&self) -> u32 {
        self.inner.sector_size()
    }

    fn unreadable_sectors(&self) -> u64 {
        self.inner.unreadable_sectors()
    }

    fn parallel_readers(&self) -> usize {
        self.inner.parallel_readers()
    }
}

/// Handles kept per source, so reads from several threads do not queue on one.
pub(crate) const READ_HANDLES: usize = 4;

/// A few handles on the same source; a read takes whichever is free.
pub(crate) struct HandlePool<T> {
    items: Vec<Mutex<T>>,
    next: std::sync::atomic::AtomicUsize,
}

impl<T> HandlePool<T> {
    pub(crate) fn new(items: Vec<T>) -> Self {
        Self {
            items: items.into_iter().map(Mutex::new).collect(),
            next: Default::default(),
        }
    }

    pub(crate) fn take(&self) -> std::sync::MutexGuard<'_, T> {
        if let Some(free) = self.items.iter().find_map(|i| i.try_lock().ok()) {
            return free;
        }
        let i = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // A handle is only a file position away from usable after a panic.
        self.items[i % self.items.len()]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Cross-platform disk image reader (`.img`, `.dd`, `.raw`).
pub struct ImageFileDevice {
    files: HandlePool<File>,
    size: u64,
    sector_size: u32,
    readers: usize,
}

/// Readers for a solid-state drive (measured: two give about 40% more
/// throughput than one, four give no more).
const SSD_READERS: usize = 2;

/// Whether the drive holding the image at `path` is solid-state.
#[cfg(windows)]
fn on_solid_state(path: &Path) -> bool {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = abs.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) => trim_enabled(&format!(r"\\.\{letter}:")),
        _ => false,
    }
}

#[cfg(not(windows))]
fn on_solid_state(_path: &Path) -> bool {
    false
}

impl ImageFileDevice {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut size = file.metadata()?.len();
        if size == 0 {
            // A Linux block device (`/dev/sdb`) has no length in its metadata;
            // seeking to the end gives it.
            size = file.seek(SeekFrom::End(0))?;
            file.seek(SeekFrom::Start(0))?;
        }
        let mut files = vec![file];
        while files.len() < READ_HANDLES {
            files.push(File::open(path)?);
        }
        Ok(Self {
            files: HandlePool::new(files),
            readers: if on_solid_state(path) { SSD_READERS } else { 1 },
            size,
            sector_size: 512,
        })
    }
}

impl BlockDevice for ImageFileDevice {
    fn parallel_readers(&self) -> usize {
        self.readers
    }

    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        if offset >= self.size || len == 0 {
            return Ok(Vec::new());
        }
        let to_read = len.min((self.size - offset) as usize);
        let mut buf = vec![0u8; to_read];
        let mut guard = self.files.take();
        guard.seek(SeekFrom::Start(offset))?;
        let mut total = 0;
        while total < to_read {
            let n = guard.read(&mut buf[total..])?;
            if n == 0 {
                break;
            }
            total += n;
        }
        buf.truncate(total);
        Ok(buf)
    }

    fn total_size(&self) -> u64 {
        self.size
    }

    fn sector_size(&self) -> u32 {
        self.sector_size
    }
}

/// Sector-aligned caching wrapper around any `BlockDevice` (64 KB aligned blocks).
pub struct CachedBlockDevice {
    inner: Arc<dyn BlockDevice>,
    chunk_size: usize,
    max_chunks: usize,
    cache: Mutex<ChunkLru>,
}

struct ChunkLru {
    order: VecDeque<(u64, Arc<Vec<u8>>)>,
}

impl ChunkLru {
    fn get(&mut self, key: u64) -> Option<Arc<Vec<u8>>> {
        let pos = self.order.iter().position(|(k, _)| *k == key)?;
        let item = self.order.remove(pos)?;
        let val = Arc::clone(&item.1);
        self.order.push_back(item);
        Some(val)
    }

    fn insert(&mut self, key: u64, val: Arc<Vec<u8>>, max_chunks: usize) {
        if let Some(pos) = self.order.iter().position(|(k, _)| *k == key) {
            self.order.remove(pos);
        }
        self.order.push_back((key, val));
        while self.order.len() > max_chunks {
            self.order.pop_front();
        }
    }
}

impl CachedBlockDevice {
    pub fn new(inner: Arc<dyn BlockDevice>) -> Self {
        Self {
            inner,
            chunk_size: 65536,
            max_chunks: 256, // 16 MB cache
            cache: Mutex::new(ChunkLru {
                order: VecDeque::with_capacity(256),
            }),
        }
    }
}

impl BlockDevice for CachedBlockDevice {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let total = self.inner.total_size();
        if offset >= total || len == 0 {
            return Ok(Vec::new());
        }
        let target_len = len.min((total - offset) as usize);

        // Large contiguous reads bypass the small-block cache to avoid cache churn.
        if target_len >= self.chunk_size * 4 {
            let align = (self.inner.sector_size().max(512)) as u64;
            let aligned_start = (offset / align) * align;
            let end = offset + target_len as u64;
            let aligned_end = end.div_ceil(align) * align;
            let raw_len = (aligned_end - aligned_start) as usize;
            let raw = self.inner.read_at(aligned_start, raw_len)?;
            let head = (offset - aligned_start) as usize;
            let available = raw.len().saturating_sub(head);
            let copy_len = target_len.min(available);
            return Ok(raw[head..head + copy_len].to_vec());
        }

        let mut out = Vec::with_capacity(target_len);
        let mut cur = offset;
        let mut remaining = target_len;
        let cs = self.chunk_size as u64;

        while remaining > 0 {
            let chunk_start = (cur / cs) * cs;
            let in_chunk = (cur - chunk_start) as usize;
            let cached = {
                let mut guard = self
                    .cache
                    .lock()
                    .map_err(|_| io::Error::other("cache lock poisoned"))?;
                guard.get(chunk_start)
            };

            let chunk = match cached {
                Some(c) => c,
                None => {
                    let bad_before = self.inner.unreadable_sectors();
                    let data = Arc::new(self.inner.read_at(chunk_start, self.chunk_size)?);
                    // A chunk with zero-filled bad sectors is not cached: a later read
                    // (e.g. recovery after a preview) must hit the bad sectors again so
                    // they are counted for that file too.
                    if self.inner.unreadable_sectors() == bad_before {
                        let mut guard = self
                            .cache
                            .lock()
                            .map_err(|_| io::Error::other("cache lock poisoned"))?;
                        guard.insert(chunk_start, Arc::clone(&data), self.max_chunks);
                    }
                    data
                }
            };

            if in_chunk >= chunk.len() {
                break;
            }
            let take = remaining.min(chunk.len() - in_chunk);
            out.extend_from_slice(&chunk[in_chunk..in_chunk + take]);
            cur += take as u64;
            remaining -= take;
        }
        Ok(out)
    }

    fn total_size(&self) -> u64 {
        self.inner.total_size()
    }

    fn sector_size(&self) -> u32 {
        self.inner.sector_size()
    }

    fn unreadable_sectors(&self) -> u64 {
        self.inner.unreadable_sectors()
    }

    fn parallel_readers(&self) -> usize {
        self.inner.parallel_readers()
    }
}

/// Detect filesystem magic from the first 4 KB of a volume or partition.
pub fn detect_filesystem(dev: &dyn BlockDevice) -> FileSystemKind {
    let Ok(boot) = dev.read_at(0, 4096) else {
        return FileSystemKind::Unknown;
    };
    if boot.len() < 512 {
        return FileSystemKind::Unknown;
    }
    if is_bitlocker_boot(&boot) {
        // Its header imitates FAT32, but the contents are encrypted.
        return FileSystemKind::Unknown;
    }
    if &boot[3..11] == b"NTFS    " {
        return FileSystemKind::Ntfs;
    }
    if &boot[3..11] == b"EXFAT   " {
        return FileSystemKind::ExFat;
    }
    if &boot[82..90] == b"FAT32   " {
        return FileSystemKind::Fat32;
    }
    if crate::core::refs::is_refs_boot(&boot) {
        return FileSystemKind::ReFs;
    }
    // ext2/3/4: the superblock sits 1024 bytes in, whatever the block size.
    if boot.len() >= 2048 && crate::core::ext4::is_ext_superblock(&boot[1024..2048]) {
        return FileSystemKind::Ext4;
    }
    if crate::core::hfs::looks_like_hfs_plus(&boot) {
        return FileSystemKind::HfsPlus;
    }
    if crate::core::apfs::is_apfs_container(&boot) {
        return FileSystemKind::Apfs;
    }
    // A wiped or damaged primary superblock: ext keeps backups in later groups.
    // Only for a volume with no partition table / boot signature of its own
    // (a disk's table must not be taken for a file system), and only after
    // everything cheaper has said no.
    let has_table = (boot[510] == 0x55 && boot[511] == 0xAA)
        || (boot.len() >= 520 && &boot[512..520] == b"EFI PART");
    if !has_table && crate::core::ext4::has_backup_superblock(dev) {
        return FileSystemKind::Ext4;
    }
    // Backup FAT32 detection by BPB signature
    let bytes_per_sec = u16::from_le_bytes([boot[11], boot[12]]);
    let fat_sz16 = u16::from_le_bytes([boot[22], boot[23]]);
    let root_ent = u16::from_le_bytes([boot[17], boot[18]]);
    let fat_sz32 = u32::from_le_bytes([boot[36], boot[37], boot[38], boot[39]]);
    if boot[510] == 0x55
        && boot[511] == 0xAA
        && bytes_per_sec.is_power_of_two()
        && bytes_per_sec >= 512
        && fat_sz16 == 0
        && root_ent == 0
        && fat_sz32 > 0
    {
        return FileSystemKind::Fat32;
    }
    FileSystemKind::Unknown
}

/// Where a file system keeps copies of its boot sector, for each possible sector
/// size: NTFS in the volume's last sector, FAT32 at sector 6, exFAT at sector 12.
fn backup_boot_offsets(dev: &dyn BlockDevice, kind: FileSystemKind) -> Vec<u64> {
    const SECTOR_SIZES: [u64; 4] = [512, 1024, 2048, 4096];
    let total = dev.total_size();
    match kind {
        FileSystemKind::Ntfs => SECTOR_SIZES
            .iter()
            .filter_map(|&s| total.checked_sub(s).map(|o| o / s * s))
            .collect(),
        FileSystemKind::Fat32 => SECTOR_SIZES.iter().map(|&s| 6 * s).collect(),
        FileSystemKind::ExFat => SECTOR_SIZES.iter().map(|&s| 12 * s).collect(),
        _ => Vec::new(),
    }
}

/// Reads the boot sector of a `kind` volume, falling back to the file system's
/// backup copy when the first sector is damaged or wiped (TestDisk does the
/// same). `valid` decides whether a sector is usable. Returns the sector and
/// whether it is the backup.
pub fn read_boot_sector(
    dev: &dyn BlockDevice,
    kind: FileSystemKind,
    valid: &dyn Fn(&[u8]) -> bool,
) -> io::Result<(Vec<u8>, bool)> {
    let primary = dev.read_at(0, 512)?;
    if valid(&primary) {
        return Ok((primary, false));
    }
    for off in backup_boot_offsets(dev, kind) {
        if let Ok(sec) = dev.read_at(off, 512) {
            if valid(&sec) {
                return Ok((sec, true));
            }
        }
    }
    Ok((primary, false))
}

/// File system of a volume whose own boot sector is unusable, judged from the
/// backup boot sectors. Only meaningful for a single volume (a disk with a
/// partition table would match the backup of its last partition).
pub fn detect_filesystem_from_backup(dev: &dyn BlockDevice) -> FileSystemKind {
    let sig_at = |kind: FileSystemKind, range: std::ops::Range<usize>, sig: &[u8]| {
        backup_boot_offsets(dev, kind).into_iter().any(|off| {
            dev.read_at(off, 512).is_ok_and(|s| {
                s.len() >= 512 && s[510..512] == [0x55, 0xAA] && &s[range.clone()] == sig
            })
        })
    };
    if sig_at(FileSystemKind::Ntfs, 3..11, b"NTFS    ") {
        FileSystemKind::Ntfs
    } else if sig_at(FileSystemKind::ExFat, 3..11, b"EXFAT   ") {
        FileSystemKind::ExFat
    } else if sig_at(FileSystemKind::Fat32, 82..90, b"FAT32   ") {
        FileSystemKind::Fat32
    } else {
        FileSystemKind::Unknown
    }
}

/// Boot sector of a BitLocker-encrypted volume (`-FVE-FS-`). On the disk
/// it holds ciphertext; only Windows' own volume device shows the files.
pub fn is_bitlocker_boot(boot: &[u8]) -> bool {
    crate::core::bitlocker::is_bitlocker(boot)
}

/// Whether a volume Windows refuses to read may be read from its disk instead,
/// given the first sector found there.
#[cfg_attr(not(windows), allow(dead_code))]
fn disk_copy_usable(boot: &[u8], file_system_readable: impl FnOnce() -> bool) -> bool {
    if boot.len() < 90 {
        return false;
    }
    // Checked first: a BitLocker To Go volume also looks like FAT32.
    if is_bitlocker_boot(boot) {
        // Locked: the encrypted sectors are what unlocking needs. Unlocked:
        // they must not be read in place of the files.
        return !file_system_readable();
    }
    &boot[3..11] == b"NTFS    "
        || &boot[3..11] == b"EXFAT   "
        || &boot[82..90] == b"FAT32   "
        || crate::core::refs::is_refs_boot(boot)
}

/// The source a found partition was found on, by id: `lost:<source>:<offset>`
/// is read through whatever reads `<source>`.
fn reader_id(mut id: &str) -> &str {
    while let Some((parent, _)) = id.strip_prefix("lost:").and_then(|r| r.rsplit_once(':')) {
        id = parent;
    }
    id
}

/// Unlocked BitLocker volumes of this run: the volume as listed, and its keys.
/// Kept in memory only, so a saved scan never holds a key.
static UNLOCKED: Mutex<Vec<(DeviceInfo, Arc<crate::core::bitlocker::Keys>)>> =
    Mutex::new(Vec::new());

/// Whether `info` is a BitLocker volume (locked or not).
pub fn is_bitlocker_volume(info: &DeviceInfo) -> bool {
    open_raw_device(info)
        .map(|raw| limit_to_range(raw, info))
        .and_then(|d| d.read_at(0, 512))
        .is_ok_and(|b| is_bitlocker_boot(&b))
}

/// Unlocks the BitLocker volume `base` with its password or recovery key
/// (empty: only a suspended volume opens) and returns the entry that reads
/// it decrypted.
pub fn bitlocker_device(base: &DeviceInfo, secret: &str) -> io::Result<DeviceInfo> {
    use crate::core::bitlocker::{unlock, BitLockerDevice, Secret};
    let raw = limit_to_range(open_raw_device(base)?, base);
    let secret = if secret.is_empty() {
        Secret::None
    } else {
        Secret::Text(secret)
    };
    let keys = Arc::new(unlock(raw.as_ref(), &secret)?);
    let plain = BitLockerDevice::new(raw, keys.clone());
    let mut list = UNLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    let mut info = base.clone();
    // Named after the volume, so that a saved scan finds it again (once it is
    // unlocked again) and never another one.
    info.id = format!("bitlocker:{}", base.id);
    info.fs_kind = detect_filesystem(&plain);
    info.display_name = format!("BitLocker: {}", base.display_name);
    info.base_offset = 0;
    info.part_length = 0;
    info.total_bytes = plain.total_size();
    list.retain(|(b, _)| b.id != base.id);
    list.push((base.clone(), keys));
    Ok(info)
}

/// The volume behind an unlocked BitLocker entry, read decrypted.
fn open_unlocked(id: &str) -> Option<io::Result<Arc<dyn BlockDevice>>> {
    let base_id = id.strip_prefix("bitlocker:")?;
    let unlocked = UNLOCKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(b, _)| b.id == base_id)
        .cloned();
    // Never the encrypted bytes in its place.
    let Some((base, keys)) = unlocked else {
        return Some(Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "This BitLocker volume is locked. Unlock it first.",
        )));
    };
    Some(open_raw_device(&base).map(|raw| {
        let raw = limit_to_range(raw, &base);
        Arc::new(crate::core::bitlocker::BitLockerDevice::new(raw, keys)) as Arc<dyn BlockDevice>
    }))
}

/// Whether Windows refuses raw reads of this mounted volume ("not
/// supported"): seen on BitLocker-encrypted volumes of recent Windows builds.
/// Such a volume can still be read through a shadow copy of it.
pub fn volume_read_blocked(info: &DeviceInfo) -> bool {
    #[cfg(windows)]
    {
        let p = info.raw_device_path.as_str();
        let is_volume = p.len() == 6 && p.starts_with(r"\\.\") && p.ends_with(':');
        // An unlocked BitLocker entry is read decrypted, not from its path.
        let decrypted = reader_id(&info.id).starts_with("bitlocker:");
        if !is_volume || info.bus_kind == BusKind::ImageFile || decrypted {
            return false;
        }
        match WindowsRawDevice::open(p, info.sector_size) {
            Ok(dev) => dev
                .read_at(0, 512)
                .is_err_and(|e| e.raw_os_error() == Some(50)),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = info;
        false
    }
}

/// Whether the volume has the boot sector of FAT12 or FAT16.
pub fn is_old_fat(dev: &dyn BlockDevice) -> bool {
    dev.read_at(0, 512).is_ok_and(|b| {
        b.len() == 512
            && b[510..] == [0x55, 0xAA]
            && matches!(b[0], 0xEB | 0xE9)
            && matches!(&b[54..59], b"FAT12" | b"FAT16")
    })
}

/// Discovered MBR/GPT partition entry.
#[derive(Debug, Clone)]
pub struct PartitionEntry {
    pub index: usize,
    pub offset_bytes: u64,
    pub size_bytes: u64,
    pub label: String,
    pub fs_kind: FileSystemKind,
}

/// Parse GPT or MBR partition tables from a raw disk/image.
pub fn parse_partitions(dev: &dyn BlockDevice) -> Vec<PartitionEntry> {
    let sector = dev.sector_size().max(512) as u64;
    let Ok(hdr) = dev.read_at(sector, 512) else {
        return Vec::new();
    };
    let mut parts = Vec::new();

    if hdr.len() >= 92 && &hdr[0..8] == b"EFI PART" {
        let part_lba = u64::from_le_bytes(hdr[72..80].try_into().unwrap());
        let num_entries = u32::from_le_bytes(hdr[80..84].try_into().unwrap()).min(128) as usize;
        let entry_size = u32::from_le_bytes(hdr[84..88].try_into().unwrap()) as usize;
        // The spec requires 128 * 2^n; anything huge is a corrupt header.
        if (128..=4096).contains(&entry_size) && num_entries > 0 {
            let table_at = part_lba.saturating_mul(sector);
            if let Ok(table) = dev.read_at(table_at, num_entries * entry_size) {
                for i in 0..num_entries {
                    let base = i * entry_size;
                    if base + 128 > table.len() {
                        break;
                    }
                    let e = &table[base..base + 128];
                    if e[0..16].iter().all(|&b| b == 0) {
                        continue;
                    }
                    let first_lba = u64::from_le_bytes(e[32..40].try_into().unwrap());
                    let last_lba = u64::from_le_bytes(e[40..48].try_into().unwrap());
                    // Past any disk there is: a damaged entry.
                    if last_lba < first_lba || last_lba >= u64::MAX / sector {
                        continue;
                    }
                    let name_u16: Vec<u16> = e[56..128]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .take_while(|&v| v != 0)
                        .collect();
                    let label = String::from_utf16_lossy(&name_u16);
                    let offset_bytes = first_lba * sector;
                    let size_bytes = (last_lba - first_lba + 1) * sector;
                    let slice = SliceDeviceProbe {
                        dev,
                        base: offset_bytes,
                        len: size_bytes,
                    };
                    let fs_kind = detect_filesystem(&slice);
                    parts.push(PartitionEntry {
                        index: parts.len() + 1,
                        offset_bytes,
                        size_bytes,
                        label,
                        fs_kind,
                    });
                }
            }
        }
        return parts;
    }

    // The boot sector of a volume ends like an MBR, with code where the
    // partitions would be.
    if is_old_fat(dev) {
        return parts;
    }

    // Fallback to classic MBR
    let Ok(mbr) = dev.read_at(0, 512) else {
        return Vec::new();
    };
    if mbr.len() == 512 && mbr[510] == 0x55 && mbr[511] == 0xAA {
        for i in 0..4 {
            let off = 446 + i * 16;
            let ptype = mbr[off + 4];
            if ptype == 0 || ptype == 0xEE {
                continue;
            }
            let start_lba = u32::from_le_bytes(mbr[off + 8..off + 12].try_into().unwrap()) as u64;
            let num_sectors =
                u32::from_le_bytes(mbr[off + 12..off + 16].try_into().unwrap()) as u64;
            if num_sectors == 0 {
                continue;
            }
            if is_extended_type(ptype) {
                // Logical partitions live in a chain of EBRs inside this container.
                for (start, len) in logical_partitions(dev, start_lba, sector) {
                    let slice = SliceDeviceProbe {
                        dev,
                        base: start,
                        len,
                    };
                    let fs_kind = detect_filesystem(&slice);
                    parts.push(PartitionEntry {
                        index: parts.len() + 1,
                        offset_bytes: start,
                        size_bytes: len,
                        label: format!("Logical partition {}", parts.len() + 1),
                        fs_kind,
                    });
                }
                continue;
            }
            let offset_bytes = start_lba * sector;
            let size_bytes = num_sectors * sector;
            let slice = SliceDeviceProbe {
                dev,
                base: offset_bytes,
                len: size_bytes,
            };
            let fs_kind = detect_filesystem(&slice);
            parts.push(PartitionEntry {
                index: parts.len() + 1,
                offset_bytes,
                size_bytes,
                label: format!("Partition {}", i + 1),
                fs_kind,
            });
        }
    }
    parts
}

pub(crate) fn is_extended_type(ptype: u8) -> bool {
    matches!(ptype, 0x05 | 0x0F | 0x85)
}

/// Walks the EBR chain of an extended partition starting at `ext_lba` and returns
/// each logical partition as (byte offset, byte length). Every EBR holds one
/// logical entry (relative to that EBR) and a link to the next EBR (relative to
/// the start of the extended partition).
fn logical_partitions(dev: &dyn BlockDevice, ext_lba: u64, sector: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut ebr_lba = ext_lba;
    while out.len() < 128 && seen.insert(ebr_lba) {
        let Ok(ebr) = dev.read_at(ebr_lba * sector, 512) else {
            break;
        };
        if ebr.len() < 512 || ebr[510] != 0x55 || ebr[511] != 0xAA {
            break;
        }
        let entry = |i: usize| {
            let off = 446 + i * 16;
            let ptype = ebr[off + 4];
            let start = u32::from_le_bytes(ebr[off + 8..off + 12].try_into().unwrap()) as u64;
            let count = u32::from_le_bytes(ebr[off + 12..off + 16].try_into().unwrap()) as u64;
            (ptype, start, count)
        };
        let (ptype, start, count) = entry(0);
        if ptype != 0 && count > 0 {
            out.push(((ebr_lba + start) * sector, count * sector));
        }
        let (next_type, next_start, _) = entry(1);
        if !is_extended_type(next_type) || next_start == 0 {
            break;
        }
        ebr_lba = ext_lba + next_start;
    }
    out
}

struct SliceDeviceProbe<'a> {
    dev: &'a dyn BlockDevice,
    base: u64,
    len: u64,
}

impl<'a> BlockDevice for SliceDeviceProbe<'a> {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        if offset >= self.len {
            return Ok(Vec::new());
        }
        self.dev
            .read_at(self.base + offset, len.min((self.len - offset) as usize))
    }

    fn total_size(&self) -> u64 {
        self.len
    }

    fn sector_size(&self) -> u32 {
        self.dev.sector_size()
    }
}

/// Opens a disk or image by its path: a file as an image (VHD, VHDX, E01 or
/// raw), anything else as a raw device. Used for the members of a virtual RAID.
pub fn open_path(path: &str) -> io::Result<Arc<dyn BlockDevice>> {
    if Path::new(path).is_file() {
        return crate::core::containers::open_image(Path::new(path));
    }
    #[cfg(windows)]
    {
        Ok(Arc::new(WindowsRawDevice::open(path, 512)?))
    }
    #[cfg(not(windows))]
    {
        Ok(Arc::new(ImageFileDevice::open(Path::new(path))?))
    }
}

/// The entry for the virtual RAID `spec` (see [`crate::core::raid`]), opened
/// once to learn its size.
pub fn raid_device(spec: &crate::core::raid::RaidSpec) -> io::Result<DeviceInfo> {
    let dev = crate::core::raid::open(&spec.to_spec(), &open_path)?;
    let mut info = crate::core::raid::device_info(spec, dev.total_size());
    info.fs_kind = detect_filesystem(dev.as_ref());
    Ok(info)
}

/// Opens the raw device behind `info` with no bad-sector handling and no cache.
fn open_raw_device(info: &DeviceInfo) -> io::Result<Arc<dyn BlockDevice>> {
    let id = reader_id(&info.id);
    if let Some(dev) = open_unlocked(id) {
        return dev;
    }
    if crate::core::raid::is_raid_id(id) {
        return crate::core::raid::open(&info.raw_device_path, &open_path);
    }
    if info.bus_kind == BusKind::ImageFile {
        crate::core::containers::open_image(Path::new(&info.raw_device_path))
    } else {
        #[cfg(windows)]
        {
            let raw = WindowsRawDevice::open(&info.raw_device_path, info.sector_size)?;
            Ok(win::through_disk_if_blocked(&info.raw_device_path, raw))
        }
        #[cfg(not(windows))]
        {
            Ok(Arc::new(ImageFileDevice::open(Path::new(
                &info.raw_device_path,
            ))?))
        }
    }
}

/// Restricts `raw` to the partition / range `info` describes (if any).
fn limit_to_range(raw: Arc<dyn BlockDevice>, info: &DeviceInfo) -> Arc<dyn BlockDevice> {
    if info.base_offset > 0 || info.part_length > 0 {
        let len = if info.part_length > 0 {
            info.part_length
        } else {
            raw.total_size().saturating_sub(info.base_offset)
        };
        Arc::new(SliceBlockDevice::new(raw, info.base_offset, len))
    } else {
        raw
    }
}

/// Open a `DeviceInfo` as a ready-to-scan cached `BlockDevice`.
pub fn open_device_reader(info: &DeviceInfo) -> io::Result<Arc<dyn BlockDevice>> {
    // Bad sectors are zero-filled and counted instead of aborting the scan.
    let raw: Arc<dyn BlockDevice> = Arc::new(ResilientDevice::new(open_raw_device(info)?));
    Ok(Arc::new(CachedBlockDevice::new(limit_to_range(raw, info))))
}

/// Opens `info` for disk imaging: read errors are reported to the caller as they
/// happen (no zero-filling, no caching), so the imager can skip, retry and map them.
pub fn open_device_for_imaging(info: &DeviceInfo) -> io::Result<Arc<dyn BlockDevice>> {
    Ok(limit_to_range(open_raw_device(info)?, info))
}

/// Build `DeviceInfo` entries for a user-selected disk image file (`.img` / `.dd` / `.raw`).
pub fn inspect_image_file(path: &Path) -> io::Result<Vec<DeviceInfo>> {
    let raw = crate::core::containers::open_image(path)?;
    let total = raw.total_size();
    let filename = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let path_str = path.to_string_lossy().to_string();

    let mut out = Vec::new();
    let fs_root = detect_filesystem(raw.as_ref());
    let encrypted = raw.read_at(0, 512).is_ok_and(|b| is_bitlocker_boot(&b));
    if fs_root != FileSystemKind::Unknown || encrypted {
        out.push(DeviceInfo {
            id: format!("img:{}:0", path_str),
            display_name: format!("{} ({})", filename, format_bytes(total)),
            mount_point: None,
            volume_label: filename.clone(),
            fs_kind: fs_root,
            bus_kind: BusKind::ImageFile,
            is_removable: true,
            is_physical_partition: false,
            total_bytes: total,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: total,
            raw_device_path: path_str.clone(),
            physical_disk_number: None,
        });
    } else {
        let parts = parse_partitions(raw.as_ref());
        if parts.is_empty() {
            out.push(DeviceInfo {
                id: format!("img:{}:raw", path_str),
                display_name: format!("{} ({})", filename, format_bytes(total)),
                mount_point: None,
                volume_label: filename,
                fs_kind: FileSystemKind::Unknown,
                bus_kind: BusKind::ImageFile,
                is_removable: true,
                is_physical_partition: false,
                total_bytes: total,
                free_bytes: 0,
                sector_size: 512,
                base_offset: 0,
                part_length: total,
                raw_device_path: path_str,
                physical_disk_number: None,
            });
        } else {
            for p in parts {
                out.push(DeviceInfo {
                    id: format!("img:{}:{}", path_str, p.index),
                    display_name: format!(
                        "{} [P{}: {}] ({})",
                        filename,
                        p.index,
                        p.fs_kind,
                        format_bytes(p.size_bytes)
                    ),
                    mount_point: None,
                    volume_label: p.label,
                    fs_kind: p.fs_kind,
                    bus_kind: BusKind::ImageFile,
                    is_removable: true,
                    is_physical_partition: true,
                    total_bytes: p.size_bytes,
                    free_bytes: 0,
                    sector_size: 512,
                    base_offset: p.offset_bytes,
                    part_length: p.size_bytes,
                    raw_device_path: path_str.clone(),
                    physical_disk_number: None,
                });
            }
        }
    }
    Ok(out)
}

/// Maps a folder on a mounted drive to (index into `devices`, folder path inside
/// that volume using `/`, e.g. `Users/me/Desktop`). The longest matching mount
/// point wins, so folder-mounted volumes are found too. The volume root gives "".
///
/// Deleted files are only listed in the volume-wide MFT / FAT, not inside their
/// old folder, so "scan this folder" means: scan its volume, show that subtree.
pub fn locate_folder(devices: &[DeviceInfo], folder: &Path) -> Option<(usize, String)> {
    let raw = folder.to_string_lossy();
    let raw = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    // A Linux path keeps its backslashes: there they belong to a name.
    let windows = !raw.starts_with('/');
    let slashes = |s: &str| match windows {
        true => s.replace('\\', "/"),
        false => s.to_string(),
    };
    let path = slashes(raw);
    let (idx, rel) = devices
        .iter()
        .enumerate()
        .filter(|(_, d)| d.bus_kind != BusKind::ImageFile && !d.is_physical_partition)
        .filter_map(|(i, d)| {
            let mount = slashes(d.mount_point.as_deref()?);
            Some((i, below(&path, mount.trim_end_matches('/'), windows)?))
        })
        .min_by_key(|(_, rest)| rest.len())?;
    Some((idx, rel.trim_matches('/').to_string()))
}

/// What follows the folder `mount` in `path`, if it lies there.
fn below<'a>(path: &'a str, mount: &str, ignore_case: bool) -> Option<&'a str> {
    let mut rest = path.chars();
    for m in mount.chars() {
        let c = rest.next()?;
        // Letter by letter: lower case can be longer than upper case.
        if c != m && !(ignore_case && c.to_lowercase().eq(m.to_lowercase())) {
            return None;
        }
    }
    let rest = rest.as_str();
    (rest.is_empty() || rest.starts_with(['/', '\\'])).then_some(rest)
}

/// Drive-letter prefix comparison, used when the volume APIs are unavailable.
fn mount_prefix_matches(mount: &str, dest_dir: &Path) -> bool {
    let mount = mount.trim_end_matches(['\\', '/']);
    if mount.len() < 2 {
        return false;
    }
    let abs = std::fs::canonicalize(dest_dir).unwrap_or_else(|_| dest_dir.to_path_buf());
    let abs = abs.to_string_lossy();
    below(abs.strip_prefix("\\\\?\\").unwrap_or(&abs), mount, true).is_some()
}

/// What writing into a folder could do to the data being recovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteRisk {
    /// The folder is on another volume / disk.
    Safe,
    /// The folder is on the source: writing there can destroy deleted files.
    SourceVolume,
    /// Which disk holds the folder or the source cannot be told (Storage
    /// Spaces, dynamic disks, network folders): warn before writing.
    Unknown,
}

/// True when writing into `dest_dir` would land on the data being recovered.
/// Writers must also warn on [`WriteRisk::Unknown`]; see [`write_risk`].
pub fn is_same_volume(source: &DeviceInfo, dest_dir: &Path) -> bool {
    write_risk(source, dest_dir) == WriteRisk::SourceVolume
}

/// Compares the disk of a source without a mount point with the disks the
/// destination is on (several for LVM, RAID and multi-device btrfs).
fn disk_risk(source: Option<u32>, dest: &[u32]) -> WriteRisk {
    match source {
        Some(src) if dest.contains(&src) => WriteRisk::SourceVolume,
        Some(_) if !dest.is_empty() => WriteRisk::Safe,
        _ => WriteRisk::Unknown,
    }
}

/// Decides whether writing into `dest_dir` (a folder or a file path, which
/// need not exist yet) could overwrite the data being recovered.
///
/// - Mounted volume as source: blocked when the destination is on the same volume,
///   compared by volume GUID so folder mount points are caught too.
/// - Whole physical disk / unmounted partition as source: blocked when the
///   destination lives anywhere on that physical disk. These have no drive letter,
///   so the old letter check let `C:\Restored` through while scanning the disk
///   that holds C:.
/// - Disk image files are plain files and can be recovered next to themselves,
///   only not onto themselves.
pub fn write_risk(source: &DeviceInfo, dest_dir: &Path) -> WriteRisk {
    if source.bus_kind == BusKind::ImageFile {
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        let image = real(Path::new(&source.raw_device_path));
        return if image.is_some() && image == real(dest_dir) {
            WriteRisk::SourceVolume
        } else {
            WriteRisk::Safe
        };
    }
    if let Some(root) = crate::core::shadow::origin_root(source) {
        // Writing onto the snapshotted volume can make Windows delete old
        // shadow copies to free room: treat it as the source volume.
        let mut live = source.clone();
        live.id = String::new();
        live.mount_point = Some(root.to_string());
        return write_risk(&live, dest_dir);
    }
    let dest = volume_identity(dest_dir);

    if let Some(mount) = source.mount_point.as_deref() {
        // Same volume by identity (volume GUID on Windows, device number on
        // Linux), so folder mount points are told apart. The path prefix is a
        // fallback only: on Linux "/" is a prefix of every path.
        if let (Some((dest_vol, _)), Some((src_vol, _))) =
            (dest.as_ref(), volume_identity(Path::new(mount)))
        {
            return if *dest_vol == src_vol {
                WriteRisk::SourceVolume
            } else {
                WriteRisk::Safe
            };
        }
        return if mount_prefix_matches(mount, dest_dir) {
            WriteRisk::SourceVolume
        } else {
            WriteRisk::Unknown
        };
    }

    disk_risk(
        source.physical_disk_number,
        &dest.map(|d| d.1).unwrap_or_default(),
    )
}

/// Whether deleting a file on `source` lets the drive wipe its data (an SSD
/// with TRIM), so that a scan may well find nothing. Images and shadow copies
/// already hold the data as it was.
pub fn trims_deleted_data(source: &DeviceInfo) -> bool {
    source.bus_kind != BusKind::ImageFile
        && crate::core::shadow::origin_root(source).is_none()
        && trim_enabled(&source.raw_device_path)
}

// ======================= WINDOWS RAW DEVICE & ENUMERATION =======================

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeAta, BusTypeAtapi, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeNvme, BusTypeSas,
        BusTypeSata, BusTypeScsi, BusTypeSd, BusTypeSpaces, BusTypeUsb, CreateFileW,
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, ReadFile, SetFilePointerEx,
        FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, StorageDeviceTrimProperty,
        DEVICE_TRIM_DESCRIPTOR, DISK_GEOMETRY, DISK_GEOMETRY_EX, GET_LENGTH_INFORMATION,
        IOCTL_DISK_GET_DRIVE_GEOMETRY, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
        STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
        VOLUME_DISK_EXTENTS,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// An open handle; used by one thread at a time.
    struct Handle(HANDLE);

    // SAFETY: a file handle may be used from any thread, and `HandlePool` hands
    // each one to a single thread at a time.
    unsafe impl Send for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: owned by this value, closed once.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub struct WindowsRawDevice {
        handles: HandlePool<Handle>,
        size: u64,
        sector_size: u32,
        readers: usize,
    }

    impl WindowsRawDevice {
        pub fn open(device_path: &str, hint_sector_size: u32) -> io::Result<Self> {
            let wide = to_wide(device_path);
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ,
                    share,
                    null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                let err = unsafe { GetLastError() };
                if err == 5 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "Erisim engellendi / Access denied ({device_path}). Yonetici olarak calistirin / Run as Administrator."
                        ),
                    ));
                }
                return Err(io::Error::from_raw_os_error(err as i32));
            }

            let size = query_length(handle).unwrap_or(0);
            let sector_size = query_sector_size(handle).unwrap_or(hint_sector_size.max(512));
            // More handles on the same drive, so readers do not wait in line.
            // One is enough to work with if Windows refuses the others.
            let mut handles = vec![Handle(handle)];
            while handles.len() < READ_HANDLES {
                // SAFETY: the same arguments that just succeeded.
                let more = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        GENERIC_READ,
                        share,
                        null(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        null_mut(),
                    )
                };
                if more == INVALID_HANDLE_VALUE || more.is_null() {
                    break;
                }
                handles.push(Handle(more));
            }
            let readers = if trim_enabled(device_path) {
                SSD_READERS
            } else {
                1
            };
            Ok(Self {
                handles: HandlePool::new(handles),
                size,
                sector_size,
                readers,
            })
        }
    }

    impl BlockDevice for WindowsRawDevice {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            if len == 0 || (self.size > 0 && offset >= self.size) {
                return Ok(Vec::new());
            }
            let align = self.sector_size.max(512) as u64;
            let aligned_start = (offset / align) * align;
            let req_len = if self.size > 0 {
                len.min((self.size - offset) as usize)
            } else {
                len
            };
            let aligned_end = (offset + req_len as u64).div_ceil(align) * align;
            let read_len = (aligned_end - aligned_start) as usize;

            let mut raw = vec![0u8; read_len];
            let mut got = 0usize;

            let held = self.handles.take();
            let handle = held.0;
            unsafe {
                let mut new_pos: i64 = 0;
                if SetFilePointerEx(handle, aligned_start as i64, &mut new_pos, FILE_BEGIN) == 0 {
                    return Err(io::Error::from_raw_os_error(GetLastError() as i32));
                }
                while got < read_len {
                    let chunk = (read_len - got).min(16 * 1024 * 1024);
                    let mut n: u32 = 0;
                    let ok = ReadFile(
                        handle,
                        raw[got..].as_mut_ptr(),
                        chunk as u32,
                        &mut n,
                        null_mut(),
                    );
                    if ok == 0 {
                        return Err(io::Error::from_raw_os_error(GetLastError() as i32));
                    }
                    if n == 0 {
                        break;
                    }
                    got += n as usize;
                }
            }
            let head = (offset - aligned_start) as usize;
            let avail = got.saturating_sub(head);
            let take = req_len.min(avail);
            // Aligned reads (the scan's blocks) are handed over without a copy.
            if head == 0 {
                raw.truncate(take);
                return Ok(raw);
            }
            Ok(raw[head..head + take].to_vec())
        }

        fn parallel_readers(&self) -> usize {
            self.readers
        }

        fn total_size(&self) -> u64 {
            self.size
        }

        fn sector_size(&self) -> u32 {
            self.sector_size
        }
    }

    /// Disk size from its geometry. Unlike `IOCTL_DISK_GET_LENGTH_INFO` this
    /// works on a handle opened without read access, which is how disks are
    /// listed (without it every PhysicalDrive was skipped as 0 bytes).
    fn query_disk_size(handle: HANDLE) -> Option<u64> {
        let mut buf = [0u8; 256];
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
                null(),
                0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 || (returned as usize) < std::mem::size_of::<DISK_GEOMETRY_EX>() {
            return None;
        }
        // SAFETY: the buffer is larger than DISK_GEOMETRY_EX and was filled by the call.
        let g: DISK_GEOMETRY_EX = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
        (g.DiskSize > 0).then_some(g.DiskSize as u64)
    }

    /// (disk number, byte offset, length) of a volume that sits on one disk.
    fn volume_disk_extent(volume_path: &str) -> Option<(u32, u64, u64)> {
        let h = unsafe {
            CreateFileW(
                to_wide(volume_path).as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return None;
        }
        let mut ext: VOLUME_DISK_EXTENTS = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                h,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                null(),
                0,
                (&mut ext as *mut VOLUME_DISK_EXTENTS).cast(),
                std::mem::size_of::<VOLUME_DISK_EXTENTS>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        unsafe {
            CloseHandle(h);
        }
        // A volume spanning several disks fails here (buffer too small): fine,
        // it simply gets no fallback.
        if ok == 0 || ext.NumberOfDiskExtents != 1 {
            return None;
        }
        let e = ext.Extents[0];
        Some((e.DiskNumber, e.StartingOffset as u64, e.ExtentLength as u64))
    }

    /// Some security / anti-cheat drivers refuse raw reads of a mounted
    /// volume (`\\.\C:` answers "not supported") while the physical disk still
    /// reads fine. Then the volume is read through its disk at the volume's
    /// offset, but only when a real NTFS / FAT32 / exFAT boot sector is there,
    /// so an unlocked BitLocker volume is never read as ciphertext.
    ///
    /// A locked BitLocker volume refuses reads too. Unlocking it needs its
    /// encrypted sectors, so it is read through the disk as well.
    pub fn through_disk_if_blocked(path: &str, raw: WindowsRawDevice) -> Arc<dyn BlockDevice> {
        let is_volume = path.len() == 6 && path.starts_with(r"\\.\") && path.ends_with(':');
        if !is_volume || raw.read_at(0, 512).is_ok() {
            return Arc::new(raw);
        }
        let Some((disk, offset, len)) = volume_disk_extent(path) else {
            return Arc::new(raw);
        };
        let Ok(phys) = WindowsRawDevice::open(&format!(r"\\.\PhysicalDrive{}", disk), 512) else {
            return Arc::new(raw);
        };
        let slice = SliceBlockDevice::new(Arc::new(phys), offset, len);
        let boot_ok = slice
            .read_at(0, 512)
            .is_ok_and(|b| disk_copy_usable(&b, || file_system_readable(path)));
        if boot_ok {
            Arc::new(slice)
        } else {
            Arc::new(raw)
        }
    }

    /// Whether Windows can read the file system of the volume `\\.\X:`; it
    /// can't while BitLocker keeps the volume locked.
    fn file_system_readable(volume_path: &str) -> bool {
        let root = format!("{}\\", volume_path.trim_start_matches(r"\\.\"));
        // SAFETY: the path is null-terminated; no output is asked for.
        let ok = unsafe {
            GetVolumeInformationW(
                to_wide(&root).as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                0,
            )
        };
        ok != 0
    }

    fn query_length(handle: HANDLE) -> Option<u64> {
        let mut info = GET_LENGTH_INFORMATION { Length: 0 };
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_DISK_GET_LENGTH_INFO,
                null(),
                0,
                (&mut info as *mut GET_LENGTH_INFORMATION).cast(),
                std::mem::size_of::<GET_LENGTH_INFORMATION>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok != 0 && info.Length > 0 {
            Some(info.Length as u64)
        } else {
            None
        }
    }

    fn query_sector_size(handle: HANDLE) -> Option<u32> {
        let mut geom: DISK_GEOMETRY = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_DISK_GET_DRIVE_GEOMETRY,
                null(),
                0,
                (&mut geom as *mut DISK_GEOMETRY).cast(),
                std::mem::size_of::<DISK_GEOMETRY>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok != 0 && geom.BytesPerSector >= 512 {
            Some(geom.BytesPerSector)
        } else {
            None
        }
    }

    fn query_device_number(handle: HANDLE) -> Option<u32> {
        let mut dev_num: STORAGE_DEVICE_NUMBER = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                null(),
                0,
                (&mut dev_num as *mut STORAGE_DEVICE_NUMBER).cast(),
                std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok != 0 {
            Some(dev_num.DeviceNumber)
        } else {
            None
        }
    }

    /// Asks the drive behind `path` (a volume or a physical disk) about TRIM.
    /// Needs no access rights.
    pub fn trim_enabled(path: &str) -> bool {
        // SAFETY: the path is null-terminated; no data access is requested.
        let h = unsafe {
            CreateFileW(
                to_wide(path).as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return false;
        }
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceTrimProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        // SAFETY: plain integers, valid when zeroed.
        let mut trim: DEVICE_TRIM_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        // SAFETY: both buffers come with their sizes; `h` is closed once.
        let ok = unsafe {
            let ok = DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&query as *const STORAGE_PROPERTY_QUERY).cast(),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                (&mut trim as *mut DEVICE_TRIM_DESCRIPTOR).cast(),
                std::mem::size_of::<DEVICE_TRIM_DESCRIPTOR>() as u32,
                &mut returned,
                null_mut(),
            );
            CloseHandle(h);
            ok
        };
        ok != 0
            && returned as usize >= std::mem::size_of::<DEVICE_TRIM_DESCRIPTOR>()
            && trim.TrimEnabled
    }

    /// Volume GUID path (lowercased `\\?\volume{...}\`) and physical disk number of
    /// the volume that holds `path`. Works for paths that do not exist yet, for
    /// folder mount points and without Administrator rights.
    pub fn volume_identity(path: &Path) -> Option<(String, Vec<u32>)> {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().ok()?.join(path)
        };
        // A drive root that can't be looked into (a locked BitLocker volume)
        // still names its volume.
        let mut probe = abs.as_path();
        while !probe.exists() {
            match probe.parent() {
                Some(up) => probe = up,
                None => break,
            }
        }

        let wide = to_wide(&probe.to_string_lossy());
        let mut root = vec![0u16; 1024];
        if unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
            return None;
        }
        let mut guid = vec![0u16; 128];
        if unsafe {
            GetVolumeNameForVolumeMountPointW(root.as_ptr(), guid.as_mut_ptr(), guid.len() as u32)
        } == 0
        {
            return None;
        }
        let end = guid.iter().position(|&c| c == 0).unwrap_or(guid.len());
        let guid = String::from_utf16_lossy(&guid[..end]).to_ascii_lowercase();

        // The volume device is the GUID path without its trailing backslash.
        let h = unsafe {
            CreateFileW(
                to_wide(guid.trim_end_matches('\\')).as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        let disk = if h != INVALID_HANDLE_VALUE && !h.is_null() {
            let d = query_device_number(h);
            unsafe {
                CloseHandle(h);
            }
            d
        } else {
            None
        };
        Some((guid, disk.into_iter().collect()))
    }

    fn query_bus_type(handle: HANDLE) -> (BusKind, bool, String) {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut buf = vec![0u8; 1024];
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&query as *const STORAGE_PROPERTY_QUERY).cast(),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 || (returned as usize) < std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
            return (BusKind::Other, false, String::new());
        }
        let desc = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
        let bus = map_bus_type(desc.BusType);
        let removable = desc.RemovableMedia || matches!(bus, BusKind::Usb | BusKind::SdMmc);

        let mut model = String::new();
        if desc.ProductIdOffset != 0 && (desc.ProductIdOffset as usize) < returned as usize {
            let slice = &buf[desc.ProductIdOffset as usize..returned as usize];
            let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            model = String::from_utf8_lossy(&slice[..end]).trim().to_string();
        }
        (bus, removable, model)
    }

    #[allow(non_upper_case_globals)]
    fn map_bus_type(bt: i32) -> BusKind {
        match bt {
            BusTypeNvme => BusKind::Nvme,
            BusTypeSata | BusTypeAta | BusTypeAtapi | BusTypeSas | BusTypeScsi => BusKind::Sata,
            BusTypeUsb => BusKind::Usb,
            BusTypeSd | BusTypeMmc => BusKind::SdMmc,
            BusTypeFileBackedVirtual | BusTypeSpaces => BusKind::Virtual,
            _ => BusKind::Other,
        }
    }

    pub fn is_elevated() -> bool {
        unsafe { IsUserAnAdmin() != 0 }
    }

    pub fn relaunch_as_admin() -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let exe_w = to_wide(&exe.to_string_lossy());
        let verb_w = to_wide("runas");
        let res = unsafe {
            ShellExecuteW(
                null_mut(),
                verb_w.as_ptr(),
                exe_w.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) <= 32 {
            return Err(io::Error::other("UAC elevation cancelled or failed"));
        }
        Ok(())
    }

    pub fn enumerate_devices() -> Vec<DeviceInfo> {
        let mut devices = Vec::new();
        let mut buf = vec![0u16; 512];
        let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };

        if len > 0 {
            for slice in buf[..len as usize].split(|&c| c == 0) {
                if slice.is_empty() {
                    continue;
                }
                let root = String::from_utf16_lossy(slice);
                let drive_type = unsafe { GetDriveTypeW(to_wide(&root).as_ptr()) };
                // Skip network/CDROM drives (2 = Removable, 3 = Fixed, 6 = RAMDisk)
                if drive_type != 2 && drive_type != 3 {
                    continue;
                }

                let mut vol_name = [0u16; 128];
                let mut fs_name = [0u16; 64];
                let mut serial = 0u32;
                let mut max_comp = 0u32;
                let mut flags = 0u32;
                let ok_vol = unsafe {
                    GetVolumeInformationW(
                        to_wide(&root).as_ptr(),
                        vol_name.as_mut_ptr(),
                        vol_name.len() as u32,
                        &mut serial,
                        &mut max_comp,
                        &mut flags,
                        fs_name.as_mut_ptr(),
                        fs_name.len() as u32,
                    )
                };

                let label = if ok_vol != 0 {
                    let end = vol_name.iter().position(|&c| c == 0).unwrap_or(0);
                    String::from_utf16_lossy(&vol_name[..end])
                } else {
                    String::new()
                };
                let fs_str = if ok_vol != 0 {
                    let end = fs_name.iter().position(|&c| c == 0).unwrap_or(0);
                    String::from_utf16_lossy(&fs_name[..end])
                } else {
                    String::new()
                };

                let fs_kind = match fs_str.to_ascii_uppercase().as_str() {
                    "NTFS" => FileSystemKind::Ntfs,
                    "EXFAT" => FileSystemKind::ExFat,
                    "FAT32" => FileSystemKind::Fat32,
                    "REFS" => FileSystemKind::ReFs,
                    _ => FileSystemKind::Unknown,
                };

                let mut avail: u64 = 0;
                let mut total: u64 = 0;
                let mut free: u64 = 0;
                unsafe {
                    GetDiskFreeSpaceExW(to_wide(&root).as_ptr(), &mut avail, &mut total, &mut free);
                }

                let letter = root.trim_end_matches(['\\', '/']);
                let raw_path = format!(r"\\.\{}", letter);

                let (mut bus_kind, mut is_removable, mut model, mut phys_num, mut sector_size) =
                    (BusKind::Other, drive_type == 2, String::new(), None, 512u32);

                // Probe hardware bus + device number using volume handle (no admin needed for query)
                let h = unsafe {
                    CreateFileW(
                        to_wide(&raw_path).as_ptr(),
                        0, // query-only metadata access succeeds even without admin
                        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                        null(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        null_mut(),
                    )
                };
                if h != INVALID_HANDLE_VALUE && !h.is_null() {
                    let (b, rem, m) = query_bus_type(h);
                    bus_kind = b;
                    is_removable = is_removable || rem;
                    model = m;
                    phys_num = query_device_number(h);
                    if let Some(sec) = query_sector_size(h) {
                        sector_size = sec;
                    }
                    if total == 0 {
                        if let Some(l) = query_length(h) {
                            total = l;
                        }
                    }
                    unsafe {
                        CloseHandle(h);
                    }
                }
                // A locked volume has no size to ask for; its place on the
                // disk still has one.
                if total == 0 {
                    if let Some((_, _, len)) = volume_disk_extent(&raw_path) {
                        total = len;
                    }
                }

                let title_label = if label.is_empty() {
                    if model.is_empty() {
                        letter.to_string()
                    } else {
                        format!("{} ({})", letter, model)
                    }
                } else {
                    format!("{} [{}]", letter, label)
                };

                devices.push(DeviceInfo {
                    id: format!("vol:{}", letter),
                    display_name: format!(
                        "{} - {} ({})",
                        title_label,
                        fs_kind,
                        format_bytes(total)
                    ),
                    mount_point: Some(root),
                    volume_label: label,
                    fs_kind,
                    bus_kind,
                    is_removable,
                    is_physical_partition: false,
                    total_bytes: total,
                    free_bytes: free,
                    sector_size,
                    base_offset: 0,
                    part_length: total,
                    raw_device_path: raw_path,
                    physical_disk_number: phys_num,
                });
            }
        }

        // Also probe PhysicalDrive0..15 (useful for unmounted / formatted / raw SD cards & USBs)
        for disk_idx in 0..16u32 {
            let phys_path = format!(r"\\.\PhysicalDrive{}", disk_idx);
            let h = unsafe {
                CreateFileW(
                    to_wide(&phys_path).as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                continue;
            }
            let (bus_kind, is_removable, model) = query_bus_type(h);
            let total = query_length(h).or_else(|| query_disk_size(h)).unwrap_or(0);
            let sector_size = query_sector_size(h).unwrap_or(512);
            unsafe {
                CloseHandle(h);
            }
            if total == 0 {
                continue;
            }

            let label = if model.is_empty() {
                format!("PhysicalDrive{}", disk_idx)
            } else {
                format!("Disk {} - {}", disk_idx, model)
            };

            devices.push(DeviceInfo {
                id: format!("phys:{}", disk_idx),
                display_name: format!("{} ({})", label, format_bytes(total)),
                mount_point: None,
                volume_label: model,
                fs_kind: FileSystemKind::Unknown,
                bus_kind,
                is_removable,
                is_physical_partition: true,
                total_bytes: total,
                free_bytes: 0,
                sector_size,
                base_offset: 0,
                part_length: total,
                raw_device_path: phys_path,
                physical_disk_number: Some(disk_idx),
            });
        }

        devices
    }
}

#[cfg(windows)]
pub use win::trim_enabled;
#[cfg(windows)]
pub use win::{
    enumerate_devices, is_elevated, relaunch_as_admin, volume_identity, WindowsRawDevice,
};

/// (device `major:minor`, whole-disk number) of the volume holding `path`;
/// a path that does not exist yet is looked up through its nearest parent.
#[cfg(unix)]
pub fn volume_identity(path: &Path) -> Option<(String, Vec<u32>)> {
    use crate::core::linux;
    use std::os::unix::fs::MetadataExt;
    let (found, meta) = path
        .ancestors()
        .find_map(|p| Some((p, std::fs::metadata(p).ok()?)))?;
    let dev = linux::dev_of_st_dev(meta.dev());
    let disks_of =
        |dev| linux::disks_under(dev, &|d| linux::sysfs_node(Path::new("/sys/dev/block"), d));
    let anonymous = (format!("{}:{}", dev.0, dev.1), Vec::new());
    if dev.0 != 0 {
        return Some((anonymous.0, disks_of(dev)));
    }
    // btrfs gives every subvolume its own made-up device number: go by what
    // was mounted there instead.
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")
        .map(|t| linux::parse_mountinfo(&t))
        .unwrap_or_default();
    let real = std::fs::canonicalize(found).unwrap_or_else(|_| found.to_path_buf());
    let Some(source) = linux::mount_for(&mounts, &real)
        .filter(|m| m.source.starts_with("/dev/"))
        .and_then(|m| std::fs::canonicalize(&m.source).ok())
    else {
        return Some(anonymous);
    };
    let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return Some(anonymous);
    };
    let mut members = linux::btrfs_members(Path::new("/sys/fs/btrfs"), &name);
    if members.is_empty() {
        members.push(name);
    }
    let mut disks = Vec::new();
    for member in &members {
        let rdev = std::fs::metadata(Path::new("/dev").join(member))
            .map(|m| linux::dev_of_st_dev(m.rdev()));
        let under = rdev.map(disks_of).unwrap_or_default();
        if under.is_empty() {
            return Some((members.join(","), Vec::new()));
        }
        disks.extend(under);
    }
    Some((members.join(","), disks))
}

#[cfg(not(any(windows, unix)))]
pub fn volume_identity(_path: &Path) -> Option<(String, Vec<u32>)> {
    None
}

/// A solid-state disk that accepts discards (sysfs).
#[cfg(not(windows))]
pub fn trim_enabled(path: &str) -> bool {
    let Some(name) = Path::new(path).file_name() else {
        return false;
    };
    let Ok(mut dir) = std::fs::canonicalize(Path::new("/sys/class/block").join(name)) else {
        return false;
    };
    if dir.join("partition").exists() {
        dir.pop();
    }
    let value = |f: &str| {
        std::fs::read_to_string(dir.join("queue").join(f))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
    };
    value("rotational") == Some(0) && value("discard_max_bytes").is_some_and(|b| b > 0)
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    libc_geteuid() == 0
}

#[cfg(not(windows))]
fn libc_geteuid() -> u32 {
    // Avoid requiring libc crate: read /proc/self/status Uid on Linux
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                if let Some(euid) = rest.split_whitespace().nth(1) {
                    return euid.parse::<u32>().unwrap_or(1000);
                }
            }
        }
    }
    1000
}

/// Starts the app again as root through `pkexec` (the desktop's password
/// prompt). pkexec clears the environment, so the display variables the GUI
/// needs are passed along. Inside an AppImage the mounted image is not
/// readable by root, so the AppImage file itself is started, extracted.
#[cfg(not(windows))]
pub fn relaunch_as_admin() -> io::Result<()> {
    let mut cmd = std::process::Command::new("pkexec");
    cmd.arg("env");
    for var in [
        "DISPLAY",
        "XAUTHORITY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XDG_SESSION_TYPE",
        "DBUS_SESSION_BUS_ADDRESS",
        "LANG",
    ] {
        if let Ok(v) = std::env::var(var) {
            cmd.arg(format!("{}={}", var, v));
        }
    }
    match std::env::var_os("APPIMAGE") {
        Some(appimage) => {
            cmd.arg(appimage).arg("--appimage-extract-and-run");
        }
        None => {
            cmd.arg(std::env::current_exe()?);
        }
    }
    cmd.args(std::env::args_os().skip(1));
    cmd.spawn().map(|_| ())
}

/// Disks and partitions of this Linux machine (see [`crate::core::linux`]).
#[cfg(not(windows))]
pub fn enumerate_devices() -> Vec<DeviceInfo> {
    use crate::core::linux;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")
        .map(|t| linux::parse_mountinfo(&t))
        .unwrap_or_default();
    let labels = linux::read_labels(Path::new("/dev/disk/by-label"));
    // Reading a device needs root; without it every probe says Unknown.
    let probe = |path: &str| {
        ImageFileDevice::open(Path::new(path))
            .map_or(FileSystemKind::Unknown, |d| detect_filesystem(&d))
    };
    linux::list_devices(Path::new("/sys/block"), &mounts, &labels, &probe)
}

#[cfg(test)]
mod disk_fallback_tests {
    use super::*;

    fn boot(oem: &[u8; 8]) -> [u8; 512] {
        let mut b = [0u8; 512];
        b[3..11].copy_from_slice(oem);
        b
    }

    #[test]
    fn a_blocked_volume_is_read_from_its_disk() {
        assert!(disk_copy_usable(&boot(b"NTFS    "), || true));
        assert!(!disk_copy_usable(&boot(b"????????"), || true));
    }

    #[test]
    fn bitlocker_sectors_are_read_from_the_disk_only_while_locked() {
        // Regression: a locked drive letter could not be unlocked, because
        // neither the volume nor the disk was read.
        let locked = boot(b"-FVE-FS-");
        assert!(disk_copy_usable(&locked, || false));
        assert!(!disk_copy_usable(&locked, || true));
    }
}

#[cfg(all(test, windows))]
mod same_volume_tests {
    use super::*;

    fn source(mount: Option<&str>, disk: Option<u32>, bus: BusKind) -> DeviceInfo {
        DeviceInfo {
            id: "test".into(),
            display_name: "test".into(),
            mount_point: mount.map(str::to_string),
            volume_label: String::new(),
            fs_kind: FileSystemKind::Unknown,
            bus_kind: bus,
            is_removable: false,
            is_physical_partition: mount.is_none(),
            total_bytes: 0,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: 0,
            raw_device_path: String::new(),
            physical_disk_number: disk,
        }
    }

    #[test]
    fn volume_identity_resolves_missing_paths_to_their_volume() {
        let existing = volume_identity(Path::new(r"C:\Windows")).expect("C: volume");
        let missing =
            volume_identity(Path::new(r"C:\Windows\no\such\folder\yet")).expect("C: volume");
        assert_eq!(existing, missing);
        assert!(existing.0.starts_with(r"\\?\volume{"), "{}", existing.0);
    }

    #[test]
    fn whole_disk_source_blocks_any_destination_on_that_disk() {
        // Regression: a PhysicalDrive source has no drive letter, so the old check
        // allowed recovering into C:\ while scanning the disk that holds C:.
        let (_, disks) = volume_identity(Path::new(r"C:\")).expect("C: volume");
        let Some(&disk) = disks.first() else {
            return; // spanned / virtual system volume: no single disk number
        };
        let dest = Path::new(r"C:\OpenRecover_Restored");
        assert!(is_same_volume(
            &source(None, Some(disk), BusKind::Nvme),
            dest
        ));
        assert!(!is_same_volume(
            &source(None, Some(disk + 100), BusKind::Nvme),
            dest
        ));
    }

    #[test]
    fn shadow_copy_source_blocks_its_live_volume() {
        // Writing onto the snapshotted drive can make Windows drop old
        // snapshots to free room, so recovering onto C: is refused.
        let shadows = crate::core::shadow::parse_listing(
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1|C:|2026-12-04 23:50",
        );
        let live = source(Some(r"C:\"), None, BusKind::Nvme);
        let snap = crate::core::shadow::as_devices(&shadows, &[live]).remove(0);
        assert!(snap.mount_point.is_none());
        assert!(is_same_volume(&snap, Path::new(r"C:\OpenRecover_Restored")));
        assert!(!is_same_volume(&snap, Path::new(r"Z:\Restored")));
    }

    #[test]
    fn an_unidentified_disk_is_not_reported_as_safe() {
        // Storage Spaces and dynamic disks have no single disk number; that
        // used to read as "a different disk" and let the write through.
        assert_eq!(disk_risk(Some(1), &[1]), WriteRisk::SourceVolume);
        assert_eq!(disk_risk(Some(2), &[1, 2]), WriteRisk::SourceVolume);
        assert_eq!(disk_risk(Some(1), &[2]), WriteRisk::Safe);
        assert_eq!(disk_risk(Some(1), &[]), WriteRisk::Unknown);
        assert_eq!(disk_risk(None, &[1]), WriteRisk::Unknown);
        let dest = Path::new(r"C:\OpenRecover_Restored");
        assert_eq!(
            write_risk(&source(None, None, BusKind::Nvme), dest),
            WriteRisk::Unknown
        );
        assert_eq!(
            write_risk(&source(None, None, BusKind::ImageFile), dest),
            WriteRisk::Safe
        );
    }

    #[test]
    fn mounted_volume_and_image_sources() {
        let dest = Path::new(r"C:\OpenRecover_Restored\sub");
        assert!(is_same_volume(
            &source(Some(r"C:\"), None, BusKind::Sata),
            dest
        ));
        assert!(!is_same_volume(
            &source(None, None, BusKind::ImageFile),
            dest
        ));
    }
}

#[cfg(test)]
mod resilient_tests {
    use super::*;

    /// Device whose reads fail whenever they touch `bad` (byte range), like a
    /// disk with a damaged area. `fatal` makes every read fail with that kind.
    pub(crate) struct FlakyDev {
        pub data: Vec<u8>,
        pub bad: std::ops::Range<u64>,
        pub fatal: Option<io::ErrorKind>,
    }

    impl BlockDevice for FlakyDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            if let Some(kind) = self.fatal {
                return Err(io::Error::new(kind, "fatal"));
            }
            let end = (offset + len as u64).min(self.data.len() as u64);
            if offset < self.bad.end && end > self.bad.start {
                return Err(io::Error::other("CRC error"));
            }
            if offset >= end {
                return Ok(Vec::new());
            }
            Ok(self.data[offset as usize..end as usize].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.data.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    #[test]
    fn bad_sector_is_zero_filled_and_counted() {
        let data: Vec<u8> = (0..64 * 1024).map(|i| (i % 251 + 1) as u8).collect();
        let dev = ResilientDevice::new(Arc::new(FlakyDev {
            data: data.clone(),
            bad: 10_240..10_752, // exactly sector 20
            fatal: None,
        }));

        let got = dev.read_at(0, data.len()).unwrap();
        assert_eq!(got.len(), data.len());
        assert!(got[10_240..10_752].iter().all(|&b| b == 0));
        assert_eq!(&got[..10_240], &data[..10_240]);
        assert_eq!(&got[10_752..], &data[10_752..]);
        assert_eq!(dev.unreadable_sectors(), 1);
    }

    #[test]
    fn permission_errors_are_not_hidden() {
        let dev = ResilientDevice::new(Arc::new(FlakyDev {
            data: vec![0; 4096],
            bad: 0..0,
            fatal: Some(io::ErrorKind::PermissionDenied),
        }));
        assert_eq!(
            dev.read_at(0, 4096).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(dev.unreadable_sectors(), 0);
    }

    #[test]
    fn cached_bad_sectors_are_counted_on_every_read() {
        // Regression: the cache kept the zero-filled chunk, so recovering a file after
        // previewing it reported no bad sectors and called it intact.
        let data = vec![9u8; 128 * 1024];
        let dev = CachedBlockDevice::new(Arc::new(ResilientDevice::new(Arc::new(FlakyDev {
            data,
            bad: 1024..1536,
            fatal: None,
        }))));
        assert!(dev.read_at(0, 4096).unwrap()[1024..1536]
            .iter()
            .all(|&b| b == 0));
        assert_eq!(dev.unreadable_sectors(), 1);
        dev.read_at(0, 4096).unwrap();
        assert_eq!(dev.unreadable_sectors(), 2);
        // Clean chunks are still served from the cache.
        assert_eq!(dev.read_at(70_000, 16).unwrap(), vec![9u8; 16]);
    }

    #[test]
    fn bitlocker_volume_is_not_taken_for_fat32() {
        // A BitLocker boot sector imitates FAT32 (label at 82) but is encrypted.
        let mut boot = vec![0u8; 4096];
        boot[3..11].copy_from_slice(b"-FVE-FS-");
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[82..90].copy_from_slice(b"FAT32   ");
        boot[510] = 0x55;
        boot[511] = 0xAA;
        assert!(is_bitlocker_boot(&boot));
        struct One(Vec<u8>);
        impl BlockDevice for One {
            fn read_at(&self, o: u64, l: usize) -> io::Result<Vec<u8>> {
                let o = (o as usize).min(self.0.len());
                Ok(self.0[o..(o + l).min(self.0.len())].to_vec())
            }
            fn total_size(&self) -> u64 {
                self.0.len() as u64
            }
            fn sector_size(&self) -> u32 {
                512
            }
        }
        assert_eq!(detect_filesystem(&One(boot)), FileSystemKind::Unknown);
    }

    #[test]
    fn logical_partitions_in_extended_partition_are_listed() {
        let mut data = vec![0u8; 400 * 512];
        let entry = |buf: &mut [u8], sector: usize, slot: usize, ptype: u8, start: u32, n: u32| {
            let off = sector * 512 + 446 + slot * 16;
            buf[off + 4] = ptype;
            buf[off + 8..off + 12].copy_from_slice(&start.to_le_bytes());
            buf[off + 12..off + 16].copy_from_slice(&n.to_le_bytes());
            buf[sector * 512 + 510] = 0x55;
            buf[sector * 512 + 511] = 0xAA;
        };
        entry(&mut data, 0, 0, 0x07, 10, 50); // primary
        entry(&mut data, 0, 1, 0x05, 100, 200); // extended container
        entry(&mut data, 100, 0, 0x07, 1, 50); // logical 1 (relative to its EBR)
        entry(&mut data, 100, 1, 0x05, 60, 100); // next EBR (relative to container)
        entry(&mut data, 160, 0, 0x0B, 1, 20); // logical 2
        let dev = FlakyDev {
            data,
            bad: 0..0,
            fatal: None,
        };
        let parts: Vec<(u64, u64)> = parse_partitions(&dev)
            .iter()
            .map(|p| (p.offset_bytes / 512, p.size_bytes / 512))
            .collect();
        assert_eq!(parts, vec![(10, 50), (101, 50), (161, 20)]);
    }

    #[test]
    fn short_read_at_end_of_device_is_not_a_bad_sector() {
        let dev = ResilientDevice::new(Arc::new(FlakyDev {
            data: vec![7; 1000],
            bad: 0..0,
            fatal: None,
        }));
        assert_eq!(dev.read_at(512, 4096).unwrap().len(), 488);
        assert_eq!(dev.unreadable_sectors(), 0);
    }
}

#[cfg(test)]
mod locate_folder_tests {
    use super::*;

    fn vol(mount: &str) -> DeviceInfo {
        DeviceInfo {
            id: format!("vol:{}", mount),
            display_name: mount.into(),
            mount_point: Some(mount.into()),
            volume_label: String::new(),
            fs_kind: FileSystemKind::Ntfs,
            bus_kind: BusKind::Nvme,
            is_removable: false,
            is_physical_partition: false,
            total_bytes: 0,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: 0,
            raw_device_path: String::new(),
            physical_disk_number: None,
        }
    }

    #[test]
    fn folder_maps_to_its_volume_and_inner_path() {
        let devices = vec![vol(r"C:\"), vol(r"D:\"), vol(r"C:\Mount\Data\")];
        let at = |p: &str| locate_folder(&devices, Path::new(p));

        assert_eq!(
            at(r"C:\Users\Musa\Desktop"),
            Some((0, "Users/Musa/Desktop".into()))
        );
        assert_eq!(
            at(r"c:\users\Musa\Masaüstü\"),
            Some((0, "users/Musa/Masaüstü".into()))
        );
        assert_eq!(at(r"D:\"), Some((1, String::new())));
        // A volume mounted into a folder wins over the drive that holds the folder.
        assert_eq!(at(r"C:\Mount\Data\Photos"), Some((2, "Photos".into())));
        // "C:\Mount\DataOld" is not inside the "C:\Mount\Data" mount point.
        assert_eq!(at(r"C:\Mount\DataOld"), Some((0, "Mount/DataOld".into())));
        assert_eq!(at(r"E:\Nothing"), None);
        // Letters whose lower case is longer, before and inside the match.
        assert_eq!(
            at(r"C:\İİİ\Yeni"),
            Some((0, "İİİ/Yeni".into())),
            "nothing is cut off"
        );
        let devices = vec![vol(r"C:\"), vol(r"C:\İş\Veri\")];
        let found = locate_folder(&devices, Path::new(r"c:\İş\veri\Fotoğraf"));
        assert_eq!(found, Some((1, "Fotoğraf".into())));
    }

    #[test]
    fn linux_folders_map_to_their_volume() {
        let devices = vec![vol("/"), vol("/media/musa/USB"), vol("/home")];
        let at = |p: &str| locate_folder(&devices, Path::new(p));
        assert_eq!(at("/media/musa/USB/Film"), Some((1, "Film".into())));
        assert_eq!(at("/media/musa/USB"), Some((1, String::new())));
        assert_eq!(
            at("/media/musa/usb/x"),
            Some((0, "media/musa/usb/x".into()))
        );
        assert_eq!(at("/home/a\\b"), Some((2, "a\\b".into())));
        assert_eq!(at("/homes"), Some((0, "homes".into())));
    }

    #[test]
    fn a_mount_prefix_ends_at_a_separator() {
        assert!(mount_prefix_matches("/mnt/usb", Path::new("/mnt/usb/out")));
        assert!(!mount_prefix_matches(
            "/mnt/usb",
            Path::new("/mnt/usb2/out")
        ));
        assert!(mount_prefix_matches(r"Q:\", Path::new(r"q:\out")));
    }

    #[test]
    fn sources_on_other_sources_open_through_them() {
        assert_eq!(reader_id(r"lost:img:C:\a.img:0:1048576"), r"img:C:\a.img:0");
        assert_eq!(
            reader_id("lost:lost:bitlocker:vol:E::5:9"),
            "bitlocker:vol:E:"
        );
        assert_eq!(reader_id("vol:E:"), "vol:E:");

        // A locked volume is refused, not read encrypted; so is one named by
        // its number, as scans saved by older versions have it.
        let dir = std::env::temp_dir();
        let path = dir.join(format!("openrecover_ids_{}.img", std::process::id()));
        let path2 = path.with_extension("b.img");
        std::fs::write(&path, vec![1u8; 128 * 1024]).unwrap();
        std::fs::write(&path2, vec![2u8; 128 * 1024]).unwrap();
        let mut dev = vol("X");
        dev.bus_kind = BusKind::ImageFile;
        dev.raw_device_path = path.display().to_string();
        for id in [
            "bitlocker:0",
            "bitlocker:vol:E:",
            "lost:bitlocker:vol:E::512",
        ] {
            dev.id = id.into();
            assert!(open_device_reader(&dev).is_err(), "{id}");
        }
        // A partition found on an array reads the array.
        let spec = format!("raid0:64k:{},{}", path.display(), path2.display());
        dev.bus_kind = BusKind::Virtual;
        dev.id = format!("lost:{spec}:65536");
        dev.raw_device_path = spec;
        dev.base_offset = 65536;
        let got = open_device_reader(&dev).unwrap().read_at(0, 4).unwrap();
        assert_eq!(got, [2; 4]);

        // An image can take recovered files next to it, but not itself.
        dev.bus_kind = BusKind::ImageFile;
        dev.raw_device_path = path.display().to_string();
        assert_eq!(write_risk(&dev, &path), WriteRisk::SourceVolume);
        assert_eq!(write_risk(&dev, &path2), WriteRisk::Safe);
        assert_eq!(write_risk(&dev, &dir), WriteRisk::Safe);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&path2);
    }

    #[test]
    fn a_fat16_volume_is_neither_fat32_nor_a_disk_with_partitions() {
        let mut boot = vec![0x41u8; 4096];
        boot[0] = 0xEB;
        boot[54..62].copy_from_slice(b"FAT16   ");
        boot[82..90].fill(0);
        boot[510..512].copy_from_slice(&[0x55, 0xAA]);
        let path = std::env::temp_dir().join(format!("openrecover_f16_{}.img", std::process::id()));
        std::fs::write(&path, &boot).unwrap();
        let dev = ImageFileDevice::open(&path).unwrap();
        assert!(is_old_fat(&dev));
        assert!(parse_partitions(&dev).is_empty());
        drop(dev);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_damaged_partition_table_does_not_overflow() {
        let mut disk = vec![0u8; 64 * 512];
        disk[512..520].copy_from_slice(b"EFI PART");
        disk[512 + 72..512 + 80].copy_from_slice(&2u64.to_le_bytes());
        disk[512 + 80..512 + 84].copy_from_slice(&4u32.to_le_bytes());
        disk[512 + 84..512 + 88].copy_from_slice(&128u32.to_le_bytes());
        for (i, (first, last)) in [(1 << 60, u64::MAX), (0, u64::MAX), (40, 49)]
            .iter()
            .enumerate()
        {
            let e = 1024 + i * 128;
            disk[e] = 1;
            disk[e + 32..e + 40].copy_from_slice(&u64::to_le_bytes(*first));
            disk[e + 40..e + 48].copy_from_slice(&u64::to_le_bytes(*last));
        }
        struct Mem(Vec<u8>);
        impl BlockDevice for Mem {
            fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
                let o = offset.min(self.0.len() as u64) as usize;
                Ok(self.0[o..(o + len).min(self.0.len())].to_vec())
            }
            fn total_size(&self) -> u64 {
                self.0.len() as u64
            }
            fn sector_size(&self) -> u32 {
                512
            }
        }
        let parts = parse_partitions(&Mem(disk.clone()));
        assert_eq!(parts.len(), 1);
        assert_eq!(
            (parts[0].offset_bytes, parts[0].size_bytes),
            (40 * 512, 5120)
        );
        disk[512 + 72..512 + 80].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(parse_partitions(&Mem(disk)).is_empty());
    }
}
