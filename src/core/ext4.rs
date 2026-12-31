//! ext2 / ext3 / ext4 volumes: a real file-system scan instead of signature carving.
//!
//! What it reads: the superblock (64-bit group descriptors, `flex_bg`,
//! `meta_bg`, `sparse_super`, block sizes 1 KiB - 64 KiB), inodes with their
//! extent trees or legacy indirect block maps, inline data, and directories
//! (linear and htree, which are read as plain blocks).
//!
//! Deleted files are found three ways:
//! 1. Names left in the slack of directory blocks: deleting an entry only
//!    grows the previous entry's `rec_len`; older kernels left the removed
//!    entry's bytes, but since Linux 5.10 they are zeroed.
//! 2. The inode table: freed inodes keep their mode and `dtime`; block
//!    pointers survive only on old kernels (current ones clear them).
//! 3. The jbd2 journal: it holds older copies of inode-table and directory
//!    blocks, from before the file was deleted (the `extundelete`
//!    technique). This is what works on current kernels; without a journal
//!    (ext2, `^has_journal`) nothing of a deleted file is left to find.
//!
//! A damaged primary superblock or group descriptor table is survived by
//! reading a backup copy (groups 1, 3, 5, 7, 9, 25, ... keep one): the backup
//! is found by probing, checked (magic, group number, geometry, checksum) and
//! its descriptors are used instead; see [`find_backups`] and [`Fs::open`].
//!
//! Not supported: `bigalloc`, encryption (skipped), external journals,
//! compression.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

const SB_OFFSET: u64 = 1024;
const MAGIC: u16 = 0xEF53;
const ROOT_INO: u32 = 2;

const COMPAT_HAS_JOURNAL: u32 = 0x4;
const COMPAT_SPARSE_SUPER2: u32 = 0x200;
const INCOMPAT_COMPRESSION: u32 = 0x1;
const INCOMPAT_FILETYPE: u32 = 0x2;
const INCOMPAT_RECOVER: u32 = 0x4;
const INCOMPAT_JOURNAL_DEV: u32 = 0x8;
const INCOMPAT_META_BG: u32 = 0x10;
const INCOMPAT_64BIT: u32 = 0x80;
const INCOMPAT_CSUM_SEED: u32 = 0x2000;
const RO_COMPAT_SPARSE_SUPER: u32 = 0x1;
const RO_COMPAT_GDT_CSUM: u32 = 0x10;
const RO_COMPAT_BIGALLOC: u32 = 0x200;
const RO_COMPAT_METADATA_CSUM: u32 = 0x400;

const GD_INODE_UNINIT: u16 = 0x1;
const GD_BLOCK_UNINIT: u16 = 0x2;

const FL_ENCRYPT: u32 = 0x800;
const FL_INDEX: u32 = 0x1000;
const FL_EXTENTS: u32 = 0x8_0000;
const FL_INLINE_DATA: u32 = 0x1000_0000;

const EXTENT_MAGIC: u16 = 0xF30A;
const JBD2_MAGIC: u32 = 0xC03B_3998;

/// Journal bytes read at most; larger journals are cut and a warning is shown.
const JOURNAL_SCAN_MAX: u64 = 1 << 30;
/// Journal block reads allowed while recovering inodes (keeps a scan of a
/// huge disk bounded even when thousands of inodes have copies).
const JOURNAL_READ_BUDGET: u32 = 400_000;
/// Copies of one inode-table block remembered (newest first).
const MAX_COPIES_PER_BLOCK: usize = 16;
/// Copies of one other metadata block (a folder's) remembered and searched.
const MAX_DIR_COPIES_PER_BLOCK: usize = 12;
/// Journaled blocks outside the inode tables remembered in total.
const MAX_OTHER_COPIES: usize = 2_000_000;

fn le16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2)
        .map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}
fn le32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4)
        .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn be16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2)
        .map_or(0, |s| u16::from_be_bytes([s[0], s[1]]))
}
fn be32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4)
        .map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// A valid volume this scanner cannot read (the caller must not look for a
/// backup superblock: it would say the same).
fn unsupported(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, msg.to_string())
}

// ----------------------------------------------------------------- checksums

const fn crc32c_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0x82F6_3B78
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC32C_TABLE: [u32; 256] = crc32c_table();

/// CRC-32C (Castagnoli) the way ext4 uses it: the running value is passed
/// through as is, with no final inversion.
fn crc32c_raw(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = CRC32C_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// CRC-16 (reflected, polynomial 0x8005) of `uninit_bg` descriptor checksums.
fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Whether the superblock's own checksum holds (always true without
/// `metadata_csum`).
fn sb_csum_ok(sb: &[u8]) -> bool {
    le32(sb, 0x64) & RO_COMPAT_METADATA_CSUM == 0 || crc32c_raw(!0, &sb[..0x3FC]) == le32(sb, 0x3FC)
}

// ---------------------------------------------------------------- superblock

/// Whether `sb` (the 1024 bytes at offset 1024 of a volume) looks like an
/// ext2/3/4 superblock. Loose on purpose: unsupported variants (bigalloc ...)
/// are still recognized, and the scan then says what it cannot do.
pub fn is_ext_superblock(sb: &[u8]) -> bool {
    sb.len() >= 1024
        && le16(sb, 56) == MAGIC
        && le32(sb, 24) <= 6
        && le32(sb, 0) != 0
        && le32(sb, 4) != 0
        && le32(sb, 32) != 0
        && le32(sb, 40) != 0
}

#[derive(Debug, Clone)]
struct Superblock {
    inodes_count: u32,
    blocks_count: u64,
    first_data_block: u64,
    block_size: u64,
    blocks_per_group: u64,
    inodes_per_group: u64,
    inode_size: usize,
    first_ino: u32,
    compat: u32,
    incompat: u32,
    ro_compat: u32,
    desc_size: usize,
    first_meta_bg: u64,
    reserved_gdt_blocks: u64,
    backup_bgs: [u32; 2],
    journal_inum: u32,
    journal_dev: u32,
    jnl_backup_type: u8,
    jnl_blocks: [u32; 17],
    uuid: [u8; 16],
    /// Seed of the metadata checksums.
    csum_seed: u32,
    wtime: u32,
}

fn parse_superblock(b: &[u8]) -> io::Result<Superblock> {
    if !is_ext_superblock(b) {
        return Err(bad("Not an ext2/3/4 superblock"));
    }
    let incompat = le32(b, 0x60);
    let ro_compat = le32(b, 0x64);
    if incompat & INCOMPAT_COMPRESSION != 0 {
        return Err(unsupported(
            "ext volumes with compression are not supported",
        ));
    }
    if incompat & INCOMPAT_JOURNAL_DEV != 0 {
        return Err(unsupported(
            "This is an ext external journal device, not a volume",
        ));
    }
    if ro_compat & RO_COMPAT_BIGALLOC != 0 {
        return Err(unsupported("ext4 bigalloc volumes are not supported yet"));
    }
    let block_size = 1024u64 << le32(b, 24);
    let blocks_per_group = u64::from(le32(b, 0x20));
    let inodes_per_group = u64::from(le32(b, 0x28));
    if blocks_per_group == 0
        || blocks_per_group > block_size * 8
        || inodes_per_group == 0
        || inodes_per_group > block_size * 8
    {
        return Err(bad("Invalid ext group geometry"));
    }
    let rev = le32(b, 0x4C);
    let inode_size = if rev == 0 {
        128
    } else {
        usize::from(le16(b, 0x58))
    };
    if !inode_size.is_power_of_two() || inode_size < 128 || inode_size as u64 > block_size {
        return Err(bad("Invalid ext inode size"));
    }
    let wide = incompat & INCOMPAT_64BIT != 0;
    let mut blocks_count = u64::from(le32(b, 4));
    if wide {
        blocks_count |= u64::from(le32(b, 0x150)) << 32;
    }
    let desc_size = if wide { usize::from(le16(b, 0xFE)) } else { 32 };
    if !desc_size.is_power_of_two() || desc_size < 32 || desc_size as u64 > block_size {
        return Err(bad("Invalid ext group descriptor size"));
    }
    let first_data_block = u64::from(le32(b, 0x14));
    if first_data_block >= blocks_count {
        return Err(bad("Invalid ext block count"));
    }
    let mut jnl_blocks = [0u32; 17];
    for (i, v) in jnl_blocks.iter_mut().enumerate() {
        *v = le32(b, 0x10C + i * 4);
    }
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&b[0x68..0x78]);
    let csum_seed = if incompat & INCOMPAT_CSUM_SEED != 0 {
        le32(b, 0x270)
    } else {
        crc32c_raw(!0, &uuid)
    };
    Ok(Superblock {
        inodes_count: le32(b, 0),
        blocks_count,
        first_data_block,
        block_size,
        blocks_per_group,
        inodes_per_group,
        inode_size,
        first_ino: if rev == 0 { 11 } else { le32(b, 0x54).max(11) },
        compat: le32(b, 0x5C),
        incompat,
        ro_compat,
        desc_size,
        first_meta_bg: u64::from(le32(b, 0x104)),
        reserved_gdt_blocks: u64::from(le16(b, 0xCE)),
        backup_bgs: [le32(b, 0x24C), le32(b, 0x250)],
        journal_inum: le32(b, 0xE0),
        journal_dev: le32(b, 0xE4),
        jnl_backup_type: b.get(0xFD).copied().unwrap_or(0),
        jnl_blocks,
        uuid,
        csum_seed,
        wtime: le32(b, 0x30),
    })
}

// ------------------------------------------------------------------- groups

#[derive(Debug, Clone, Copy, Default)]
struct GroupDesc {
    block_bitmap: u64,
    inode_bitmap: u64,
    inode_table: u64,
    flags: u16,
    itable_unused: u32,
    used_dirs: u32,
    /// The descriptor's checksum matches (true when the volume has none).
    csum_ok: bool,
}

/// Whether descriptor `d` of group `g` carries the right checksum.
fn group_desc_csum_ok(sb: &Superblock, g: u64, d: &[u8]) -> bool {
    let group = (g as u32).to_le_bytes();
    if sb.ro_compat & RO_COMPAT_METADATA_CSUM != 0 {
        let mut c = crc32c_raw(sb.csum_seed, &group);
        c = crc32c_raw(c, &d[..0x1E]);
        c = crc32c_raw(c, &[0, 0]);
        if d.len() > 0x20 {
            c = crc32c_raw(c, &d[0x20..]);
        }
        (c & 0xFFFF) as u16 == le16(d, 0x1E)
    } else if sb.ro_compat & RO_COMPAT_GDT_CSUM != 0 {
        let mut c = crc16(0xFFFF, &sb.uuid);
        c = crc16(c, &group);
        c = crc16(c, &d[..0x1E]);
        if sb.incompat & INCOMPAT_64BIT != 0 && d.len() > 0x20 {
            c = crc16(c, &d[0x20..]);
        }
        c == le16(d, 0x1E)
    } else {
        true
    }
}

fn parse_group_desc(d: &[u8], wide: bool) -> GroupDesc {
    let hi = |o: usize| if wide { u64::from(le32(d, o)) << 32 } else { 0 };
    GroupDesc {
        block_bitmap: u64::from(le32(d, 0)) | hi(0x20),
        inode_bitmap: u64::from(le32(d, 4)) | hi(0x24),
        inode_table: u64::from(le32(d, 8)) | hi(0x28),
        flags: le16(d, 0x12),
        itable_unused: u32::from(le16(d, 0x1C))
            | if wide {
                u32::from(le16(d, 0x32)) << 16
            } else {
                0
            },
        used_dirs: u32::from(le16(d, 0x10))
            | if wide {
                u32::from(le16(d, 0x30)) << 16
            } else {
                0
            },
        csum_ok: true,
    }
}

fn is_power_of(mut n: u64, base: u64) -> bool {
    if n == 0 {
        return false;
    }
    while n.is_multiple_of(base) {
        n /= base;
    }
    n == 1
}

// -------------------------------------------------------------------- inodes

#[derive(Debug, Clone)]
struct Inode {
    mode: u16,
    size: u64,
    links: u16,
    dtime: u32,
    mtime: i64,
    flags: u32,
    generation: u32,
    iblock: [u8; 60],
    /// The whole on-disk inode; only kept for inline data (its attribute lives past the base inode).
    raw: Vec<u8>,
}

impl Inode {
    fn parse(raw: &[u8]) -> Option<Inode> {
        if raw.len() < 128 {
            return None;
        }
        let mode = le16(raw, 0);
        let flags = le32(raw, 0x20);
        let mut size = u64::from(le32(raw, 4));
        if mode & 0xF000 == 0x8000 {
            size |= u64::from(le32(raw, 0x6C)) << 32;
        }
        let mut mtime = i64::from(le32(raw, 0x10) as i32);
        // Nanosecond field: its low two bits extend the seconds past 2038.
        if raw.len() >= 0x8C && le16(raw, 0x80) >= 12 {
            mtime += i64::from(le32(raw, 0x88) & 3) << 32;
        }
        let mut iblock = [0u8; 60];
        iblock.copy_from_slice(&raw[0x28..0x28 + 60]);
        Some(Inode {
            mode,
            size,
            links: le16(raw, 0x1A),
            dtime: le32(raw, 0x14),
            mtime: mtime.max(0),
            flags,
            generation: le32(raw, 0x64),
            iblock,
            raw: if flags & FL_INLINE_DATA != 0 {
                raw.to_vec()
            } else {
                Vec::new()
            },
        })
    }

    fn is_reg(&self) -> bool {
        self.mode & 0xF000 == 0x8000
    }
    fn is_dir(&self) -> bool {
        self.mode & 0xF000 == 0x4000
    }
}

/// Which kind of inode a directory entry says it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reg,
    Dir,
    Any,
}

impl Kind {
    fn accepts(self, i: &Inode) -> bool {
        match self {
            Kind::Reg => i.is_reg(),
            Kind::Dir => i.is_dir(),
            Kind::Any => i.is_reg() || i.is_dir(),
        }
    }
}

/// A file's block layout: runs of `(first fs block or hole, length)` in file
/// order, covering `ceil(size / block size)` blocks.
#[derive(Debug, Clone, Default)]
struct Mapping {
    runs: Vec<(Option<u64>, u64)>,
    covered: u64,
    /// Blocks that hold data (not holes / uninitialized extents).
    mapped: u64,
}

impl Mapping {
    fn push(&mut self, start: Option<u64>, len: u64) {
        if len == 0 {
            return;
        }
        self.covered += len;
        if start.is_some() {
            self.mapped += len;
        }
        if let Some(last) = self.runs.last_mut() {
            match (last.0, start) {
                (None, None) => {
                    last.1 += len;
                    return;
                }
                (Some(s), Some(n)) if s + last.1 == n => {
                    last.1 += len;
                    return;
                }
                _ => {}
            }
        }
        self.runs.push((start, len));
    }

    fn hole_to(&mut self, lblk: u64) {
        if lblk > self.covered {
            self.push(None, lblk - self.covered);
        }
    }
}

/// Where a file's bytes are.
#[derive(Debug, Clone)]
enum Resolved {
    Inline(Vec<u8>),
    Map(Mapping),
}

/// `system.data` attribute of an inode with inline data: the part of the file
/// that did not fit in `i_block`.
fn ibody_inline_attr(raw: &[u8]) -> Option<Vec<u8>> {
    let start = 128 + usize::from(le16(raw, 0x80));
    if raw.len() < start + 4 || le32(raw, start) != 0xEA02_0000 {
        return None;
    }
    let base = start + 4;
    let mut p = base;
    while p + 16 <= raw.len() && le32(raw, p) != 0 {
        let name_len = usize::from(raw[p]);
        let index = raw[p + 1];
        let off = usize::from(le16(raw, p + 2));
        let size = le32(raw, p + 8) as usize;
        let name = raw.get(p + 16..p + 16 + name_len)?;
        if index == 7 && name == b"data" {
            return raw.get(base + off..base + off + size).map(<[u8]>::to_vec);
        }
        p += (16 + name_len + 3) & !3;
    }
    None
}

// ------------------------------------------------------------------ the volume

/// One older copy of a metadata block (inode table, folder), kept in the journal.
#[derive(Debug, Clone, Copy)]
struct JCopy {
    seq: u32,
    jblock: u64,
    escaped: bool,
}

struct Journal {
    /// `(first journal block, first fs block, length)` of the journal file.
    runs: Vec<(u64, u64, u64)>,
    /// fs block of an inode table -> its journaled copies, newest first.
    copies: HashMap<u64, Vec<JCopy>>,
    /// Any other journaled fs block (folder blocks among them) -> its copies,
    /// newest first. Kernels since 5.10 wipe a removed name from the folder
    /// block, so older copies are where the names of deleted files live on.
    other_copies: HashMap<u64, Vec<JCopy>>,
}

/// Callback of [`Fs::for_each_dir_buf`]: logical block, fs block, bytes.
type DirBufFn<'f> = dyn FnMut(u64, Option<u64>, &[u8]) + 'f;

struct Fs<'a> {
    dev: &'a dyn BlockDevice,
    sb: Superblock,
    groups: Vec<GroupDesc>,
    /// Bytes the device has beyond the file system's end are ignored; this is
    /// set when the device is shorter than the file system claims.
    truncated: bool,
    dev_blocks: u64,
    /// Inode tables `(first block, end block)`, sorted.
    itable_ranges: Vec<(u64, u64)>,
    /// Bitmaps and inode tables of all groups, sorted and merged.
    meta_ranges: Vec<(u64, u64)>,
    bitmap_cache: RefCell<HashMap<u64, Rc<Vec<u8>>>>,
    inode_bitmap_cache: RefCell<Option<(u64, Rc<Vec<u8>>)>>,
    journal: Option<Journal>,
    jcache: RefCell<HashMap<u64, Rc<Vec<u8>>>>,
    jreads: Cell<u32>,
    /// Set when the primary superblock or descriptor table was unusable.
    backup: Option<BackupUse>,
}

/// Which backup copy a volume is read from, and why.
#[derive(Debug, Clone, Copy)]
struct BackupUse {
    group: u64,
    /// The primary superblock itself was damaged (else only its descriptors).
    sb_damaged: bool,
}

/// Backup superblocks sit in the groups the sparse-super layout picks (1 and
/// powers of 3, 5 and 7); this is the order they are probed in.
const BACKUP_PROBE_GROUPS: [u64; 12] = [1, 3, 5, 7, 9, 25, 27, 49, 81, 125, 243, 343];
/// Probed block sizes when the primary superblock says nothing, 1 KiB - 64 KiB.
const PROBE_BLOCK_SIZES: [u64; 7] = [1024, 2048, 4096, 8192, 16384, 32768, 65536];
/// Backup candidates whose descriptors are compared, at most.
const BACKUPS_COMPARED: usize = 4;

/// A backup superblock found by [`find_backups`].
struct BackupSb {
    group: u64,
    raw: Vec<u8>,
}

/// Whether `sb`, read from group `g`'s first block, is a believable backup
/// superblock of a volume with these block size / group geometry. Strict on
/// purpose: it also decides whether random data "is" an ext volume.
fn backup_sb_valid(sb: &[u8], g: u64, bs: u64, bpg: u64, first: u64) -> bool {
    if !(is_ext_superblock(sb)
        && 1024u64 << le32(sb, 24) == bs
        && u64::from(le32(sb, 0x20)) == bpg
        && u64::from(le32(sb, 0x14)) == first
        && u64::from(le16(sb, 0x5A)) == g
        && le32(sb, 0x4C) <= 1
        && le16(sb, 0x3A) & !7 == 0
        && sb_csum_ok(sb))
    {
        return false;
    }
    let mut blocks = u64::from(le32(sb, 4));
    if le32(sb, 0x60) & INCOMPAT_64BIT != 0 {
        blocks |= u64::from(le32(sb, 0x150)) << 32;
    }
    if blocks <= first + g * bpg {
        return false;
    }
    // The invariant e2fsprogs checks too.
    let groups = (blocks - first).div_ceil(bpg);
    u64::from(le32(sb, 0)) == u64::from(le32(sb, 0x28)) * groups
}

/// Probes the places a backup superblock can be (the first block of groups 1,
/// 3, 5, 7, 9, 25, ...) for every block size, or only for `hint` = the
/// `(block size, blocks per group, first data block)` the damaged primary
/// superblock still states. With `first_only` it stops at the first hit.
fn find_backups(
    dev: &dyn BlockDevice,
    hint: Option<(u64, u64, u64)>,
    first_only: bool,
) -> Vec<BackupSb> {
    let total = dev.total_size();
    let mut geoms: Vec<(u64, u64, u64)> = hint.into_iter().collect();
    for bs in PROBE_BLOCK_SIZES {
        let g = (bs, bs * 8, u64::from(bs == 1024));
        if !geoms.contains(&g) {
            geoms.push(g);
        }
    }
    let mut found = Vec::new();
    for (bs, bpg, first) in geoms {
        for g in BACKUP_PROBE_GROUPS {
            let Some(off) = (first + g * bpg).checked_mul(bs) else {
                break;
            };
            if off.saturating_add(1024) > total {
                break;
            }
            let Ok(raw) = dev.read_at(off, 1024) else {
                continue;
            };
            if raw.len() == 1024 && backup_sb_valid(&raw, g, bs, bpg, first) {
                found.push(BackupSb { group: g, raw });
                if first_only {
                    return found;
                }
            }
        }
        if !found.is_empty() {
            break;
        }
    }
    found
}

/// Whether a volume with a wiped or damaged primary superblock still has a
/// backup one: such a volume is an ext2/3/4 volume all the same.
pub fn has_backup_superblock(dev: &dyn BlockDevice) -> bool {
    !find_backups(dev, None, true).is_empty()
}

impl<'a> Fs<'a> {
    /// Opens the volume. The primary superblock and descriptor table are used
    /// when they check out; when they do not (wiped, overwritten, corrupt), the
    /// backup copies in other groups are tried, and the one whose descriptors
    /// are the most consistent (then the newest) wins over a worse primary.
    fn open(dev: &'a dyn BlockDevice) -> io::Result<Fs<'a>> {
        let raw = dev.read_at(SB_OFFSET, 1024).unwrap_or_default();
        let sb_ok = is_ext_superblock(&raw) && sb_csum_ok(&raw);
        let primary = parse_superblock(&raw).and_then(|sb| Fs::build(dev, sb, None));
        if let Err(e) = &primary {
            if e.kind() == io::ErrorKind::Unsupported {
                return primary;
            }
        }
        // Lower is better: damaged descriptors, then a damaged superblock.
        let primary_score = primary
            .as_ref()
            .ok()
            .map(|fs| (fs.bad_groups(), usize::from(!sb_ok)));
        if primary_score == Some((0, 0)) {
            return primary;
        }

        let hint = is_ext_superblock(&raw).then(|| {
            (
                1024u64 << le32(&raw, 24),
                u64::from(le32(&raw, 0x20)),
                u64::from(le32(&raw, 0x14)),
            )
        });
        let mut unsupported_backup = None;
        let mut best: Option<((usize, usize), std::cmp::Reverse<u32>, Fs<'a>)> = None;
        for b in find_backups(dev, hint, false)
            .into_iter()
            .take(BACKUPS_COMPARED)
        {
            let sb = match parse_superblock(&b.raw) {
                Ok(sb) => sb,
                Err(e) => {
                    unsupported_backup.get_or_insert(e);
                    continue;
                }
            };
            let wtime = std::cmp::Reverse(sb.wtime);
            let Ok(mut fs) = Fs::build(dev, sb, Some(b.group)) else {
                continue;
            };
            fs.backup = Some(BackupUse {
                group: b.group,
                sb_damaged: primary_score.is_none() || !sb_ok,
            });
            let key = (fs.bad_groups(), 0);
            if best
                .as_ref()
                .is_none_or(|(k, w, _)| (key, wtime) < (*k, *w))
            {
                best = Some((key, wtime, fs));
            }
        }
        let fs = match (primary, best) {
            (Ok(_), Some((key, _, b))) if Some(key) < primary_score => b,
            (Ok(p), _) => p,
            (Err(_), Some((_, _, b))) => b,
            (Err(e), None) => return Err(unsupported_backup.unwrap_or(e)),
        };
        if !(0..fs.groups.len()).any(|g| fs.group_ok(g as u64)) {
            return Err(bad("ext group descriptors are unreadable"));
        }
        Ok(fs)
    }

    /// The file system as `sb` describes it, with the group descriptors of the
    /// primary table, or (`backup` = group) of the copy that follows group
    /// `backup`'s superblock copy.
    fn build(dev: &'a dyn BlockDevice, sb: Superblock, backup: Option<u64>) -> io::Result<Fs<'a>> {
        let bs = sb.block_size;
        let dev_blocks = dev.total_size() / bs;
        let first = sb.first_data_block;
        let fs_groups = (sb.blocks_count - first).div_ceil(sb.blocks_per_group);
        let dev_groups = dev_blocks
            .saturating_sub(first)
            .div_ceil(sb.blocks_per_group);
        let n = fs_groups.min(dev_groups);
        if n == 0 || n > (1 << 22) {
            return Err(bad("Invalid ext group count"));
        }
        let mut fs = Fs {
            dev,
            sb,
            groups: Vec::new(),
            truncated: dev_groups < fs_groups,
            dev_blocks,
            itable_ranges: Vec::new(),
            meta_ranges: Vec::new(),
            bitmap_cache: RefCell::new(HashMap::new()),
            inode_bitmap_cache: RefCell::new(None),
            journal: None,
            jcache: RefCell::new(HashMap::new()),
            jreads: Cell::new(0),
            backup: None,
        };
        fs.read_group_descriptors(n, backup);
        if backup.is_some() {
            // A backup table is as old as the last mkfs / resize / e2fsck: its
            // "never used" flags and unused-inode counts are stale, so every
            // group is read as used.
            for d in &mut fs.groups {
                d.flags = 0;
                d.itable_unused = 0;
            }
        }
        fs.index_metadata();
        Ok(fs)
    }

    /// Groups whose descriptor points outside the volume or fails its checksum.
    fn bad_groups(&self) -> usize {
        (0..self.groups.len() as u64)
            .filter(|&g| !self.group_ok(g) || !self.groups[g as usize].csum_ok)
            .count()
    }

    fn has_group_csum(&self) -> bool {
        self.sb.ro_compat & (RO_COMPAT_GDT_CSUM | RO_COMPAT_METADATA_CSUM) != 0
    }

    fn has_filetype(&self) -> bool {
        self.sb.incompat & INCOMPAT_FILETYPE != 0
    }

    fn group_first_block(&self, g: u64) -> u64 {
        self.sb.first_data_block + g * self.sb.blocks_per_group
    }

    /// Whether group `g` keeps a copy of the superblock.
    fn has_super(&self, g: u64) -> bool {
        if g == 0 {
            return true;
        }
        if self.sb.compat & COMPAT_SPARSE_SUPER2 != 0 {
            return g == u64::from(self.sb.backup_bgs[0]) || g == u64::from(self.sb.backup_bgs[1]);
        }
        if self.sb.ro_compat & RO_COMPAT_SPARSE_SUPER == 0 {
            return true;
        }
        g == 1 || is_power_of(g, 3) || is_power_of(g, 5) || is_power_of(g, 7)
    }

    fn read_group_descriptors(&mut self, n: u64, backup: Option<u64>) {
        let bs = self.sb.block_size;
        let per_block = bs / self.sb.desc_size as u64;
        let wide = self.sb.incompat & INCOMPAT_64BIT != 0 && self.sb.desc_size >= 64;
        let meta_bg = self.sb.incompat & INCOMPAT_META_BG != 0;
        let mut groups = Vec::with_capacity(n as usize);
        for i in 0..n.div_ceil(per_block) {
            let loc = if meta_bg && i >= self.sb.first_meta_bg {
                let g = i * per_block;
                self.group_first_block(g) + u64::from(self.has_super(g))
            } else {
                // Right behind the superblock copy of its group.
                backup.map_or(self.sb.first_data_block, |g| self.group_first_block(g)) + 1 + i
            };
            let blk = self.read_block(loc);
            for k in 0..per_block {
                if i * per_block + k >= n {
                    break;
                }
                let desc = blk.as_ref().map_or_else(GroupDesc::default, |b| {
                    let o = k as usize * self.sb.desc_size;
                    let raw = &b[o..o + self.sb.desc_size];
                    let mut d = parse_group_desc(raw, wide);
                    d.csum_ok = group_desc_csum_ok(&self.sb, i * per_block + k, raw);
                    d
                });
                groups.push(desc);
            }
        }
        self.groups = groups;
    }

    fn itable_blocks(&self) -> u64 {
        (self.sb.inodes_per_group * self.sb.inode_size as u64).div_ceil(self.sb.block_size)
    }

    /// Group `g`'s bitmaps and inode table lie inside the device.
    fn group_ok(&self, g: u64) -> bool {
        let Some(d) = self.groups.get(g as usize) else {
            return false;
        };
        let lim = self.dev_blocks.min(self.sb.blocks_count);
        d.inode_table != 0
            && d.inode_table + self.itable_blocks() <= lim
            && d.block_bitmap != 0
            && d.block_bitmap < lim
            && d.inode_bitmap != 0
            && d.inode_bitmap < lim
    }

    fn index_metadata(&mut self) {
        let itb = self.itable_blocks();
        let mut itables = Vec::new();
        let mut meta = Vec::new();
        for g in 0..self.groups.len() as u64 {
            if !self.group_ok(g) {
                continue;
            }
            let d = self.groups[g as usize];
            itables.push((d.inode_table, d.inode_table + itb));
            meta.push((d.inode_table, d.inode_table + itb));
            meta.push((d.block_bitmap, d.block_bitmap + 1));
            meta.push((d.inode_bitmap, d.inode_bitmap + 1));
        }
        itables.sort_unstable();
        meta.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(meta.len());
        for (s, e) in meta {
            match merged.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        self.itable_ranges = itables;
        self.meta_ranges = merged;
    }

    fn is_itable_block(&self, blk: u64) -> bool {
        let i = self.itable_ranges.partition_point(|r| r.0 <= blk);
        i > 0 && blk < self.itable_ranges[i - 1].1
    }

    fn read_block(&self, blk: u64) -> Option<Vec<u8>> {
        if blk >= self.sb.blocks_count {
            return None;
        }
        let bs = self.sb.block_size as usize;
        let v = self.dev.read_at(blk * self.sb.block_size, bs).ok()?;
        (v.len() == bs).then_some(v)
    }

    /// `(fs block, byte offset in it)` of inode `ino`'s slot in its table.
    fn inode_pos(&self, ino: u32) -> Option<(u64, usize)> {
        if ino == 0 || ino > self.sb.inodes_count {
            return None;
        }
        let g = u64::from(ino - 1) / self.sb.inodes_per_group;
        if !self.group_ok(g) {
            return None;
        }
        let idx = u64::from(ino - 1) % self.sb.inodes_per_group;
        let byte = idx * self.sb.inode_size as u64;
        let bs = self.sb.block_size;
        Some((
            self.groups[g as usize].inode_table + byte / bs,
            (byte % bs) as usize,
        ))
    }

    fn read_inode(&self, ino: u32) -> Option<Inode> {
        let (blk, off) = self.inode_pos(ino)?;
        let raw = self
            .dev
            .read_at(blk * self.sb.block_size + off as u64, self.sb.inode_size)
            .ok()?;
        if raw.len() < self.sb.inode_size {
            return None;
        }
        Inode::parse(&raw)
    }

    // ---- allocation bitmaps

    /// Block bitmap of group `g` (bit `n` = block `first + n` in use). Groups
    /// flagged `BLOCK_UNINIT` have no bitmap on disk: everything is free
    /// except the file system's own metadata. `None` when unreadable.
    fn group_bitmap(&self, g: u64) -> Option<Rc<Vec<u8>>> {
        if let Some(b) = self.bitmap_cache.borrow().get(&g) {
            return Some(Rc::clone(b));
        }
        let d = *self.groups.get(g as usize)?;
        let nbytes = self.sb.blocks_per_group.div_ceil(8) as usize;
        let bits = if self.has_group_csum() && d.flags & GD_BLOCK_UNINIT != 0 {
            self.uninit_bitmap(g)
        } else {
            if !self.group_ok(g) {
                return None;
            }
            let mut b = self.read_block(d.block_bitmap)?;
            b.truncate(nbytes);
            b
        };
        let rc = Rc::new(bits);
        let mut cache = self.bitmap_cache.borrow_mut();
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(g, Rc::clone(&rc));
        Some(rc)
    }

    /// Bitmap of a never-used group: only metadata is in use. Where unsure
    /// (backup superblock / descriptor sizes) more is marked used, never less.
    fn uninit_bitmap(&self, g: u64) -> Vec<u8> {
        let bpg = self.sb.blocks_per_group;
        let mut bm = vec![0u8; bpg.div_ceil(8) as usize];
        let first = self.group_first_block(g);
        let last = (first + bpg).min(self.sb.blocks_count);
        let mut mark = |from: u64, to: u64| {
            for b in from.max(first)..to.min(last) {
                let bit = b - first;
                bm[(bit / 8) as usize] |= 1 << (bit % 8);
            }
        };
        let gdt_blocks =
            (self.groups.len() as u64 * self.sb.desc_size as u64).div_ceil(self.sb.block_size);
        if self.sb.incompat & INCOMPAT_META_BG != 0 {
            if self.has_super(g) || g % (self.sb.block_size / self.sb.desc_size as u64) <= 1 {
                mark(first, first + 3);
            }
        } else if self.has_super(g) {
            mark(first, first + 1 + gdt_blocks + self.sb.reserved_gdt_blocks);
        }
        let i = self.meta_ranges.partition_point(|r| r.1 <= first);
        for &(s, e) in &self.meta_ranges[i..] {
            if s >= last {
                break;
            }
            mark(s, e);
        }
        bm
    }

    /// Whether block `blk` is allocated (or its state is unknown).
    fn block_used(&self, blk: u64) -> bool {
        if blk < self.sb.first_data_block || blk >= self.sb.blocks_count {
            return true;
        }
        let rel = blk - self.sb.first_data_block;
        let (g, bit) = (
            rel / self.sb.blocks_per_group,
            rel % self.sb.blocks_per_group,
        );
        let Some(bm) = self.group_bitmap(g) else {
            return true;
        };
        bm.get((bit / 8) as usize)
            .is_none_or(|b| (b >> (bit % 8)) & 1 == 1)
    }

    fn any_allocated(&self, runs: &[(Option<u64>, u64)]) -> bool {
        runs.iter().any(|&(start, len)| {
            start.is_some_and(|s| (s..s.saturating_add(len)).any(|b| self.block_used(b)))
        })
    }

    /// Whether the inode bitmap marks `ino` allocated. Unreadable counts as used.
    fn inode_allocated(&self, ino: u32) -> bool {
        let g = u64::from(ino.saturating_sub(1)) / self.sb.inodes_per_group;
        let Some(d) = self.groups.get(g as usize).copied() else {
            return true;
        };
        if self.has_group_csum() && d.flags & GD_INODE_UNINIT != 0 {
            return false;
        }
        let cached = {
            let c = self.inode_bitmap_cache.borrow();
            c.as_ref()
                .filter(|(cg, _)| *cg == g)
                .map(|(_, b)| Rc::clone(b))
        };
        let bm = match cached {
            Some(b) => b,
            None => {
                let Some(b) = self
                    .group_ok(g)
                    .then(|| self.read_block(d.inode_bitmap))
                    .flatten()
                else {
                    return true;
                };
                let rc = Rc::new(b);
                *self.inode_bitmap_cache.borrow_mut() = Some((g, Rc::clone(&rc)));
                rc
            }
        };
        let bit = u64::from(ino - 1) % self.sb.inodes_per_group;
        bm.get((bit / 8) as usize)
            .is_none_or(|b| (b >> (bit % 8)) & 1 == 1)
    }

    /// A live file: allocated, linked, not deleted.
    fn inode_live(&self, ino: u32, i: &Inode) -> bool {
        i.mode != 0 && i.links > 0 && i.dtime == 0 && self.inode_allocated(ino)
    }

    // ---- block maps

    fn resolve(&self, i: &Inode) -> Option<Resolved> {
        if i.flags & FL_ENCRYPT != 0 {
            return None;
        }
        if i.flags & FL_INLINE_DATA != 0 {
            let mut data = i.iblock.to_vec();
            if i.size > data.len() as u64 {
                data.extend(ibody_inline_attr(&i.raw)?);
            }
            data.truncate(i.size as usize);
            return (data.len() as u64 == i.size).then_some(Resolved::Inline(data));
        }
        let need = i.size.div_ceil(self.sb.block_size);
        let m = if i.flags & FL_EXTENTS != 0 {
            self.map_extents(&i.iblock, need)
        } else {
            self.map_block_pointers(&i.iblock, need)
        }?;
        Some(Resolved::Map(m))
    }

    fn map_extents(&self, root: &[u8], need: u64) -> Option<Mapping> {
        let mut exts: Vec<(u64, u64, u64, bool)> = Vec::new();
        let mut budget = 1 << 16;
        self.collect_extents(root, None, need, &mut exts, &mut budget)?;
        let mut m = Mapping::default();
        for (lblk, len, start, uninit) in exts {
            if lblk >= need {
                break;
            }
            if lblk < m.covered {
                return None; // overlapping or unsorted: not a sane tree
            }
            m.hole_to(lblk);
            m.push((!uninit).then_some(start), len.min(need - lblk));
        }
        m.hole_to(need);
        Some(m)
    }

    fn collect_extents(
        &self,
        node: &[u8],
        expect_depth: Option<u16>,
        need: u64,
        out: &mut Vec<(u64, u64, u64, bool)>,
        budget: &mut u32,
    ) -> Option<()> {
        if le16(node, 0) != EXTENT_MAGIC {
            return None;
        }
        let entries = usize::from(le16(node, 2));
        let depth = le16(node, 6);
        if entries > usize::from(le16(node, 4))
            || 12 + entries * 12 > node.len()
            || depth > 5
            || expect_depth.is_some_and(|d| d != depth)
        {
            return None;
        }
        for i in 0..entries {
            let e = &node[12 + i * 12..24 + i * 12];
            let lblk = u64::from(le32(e, 0));
            if lblk >= need {
                break;
            }
            if depth == 0 {
                let raw_len = le16(e, 4);
                let (len, uninit) = if raw_len > 32768 {
                    (u64::from(raw_len - 32768), true)
                } else {
                    (u64::from(raw_len), false)
                };
                let start = (u64::from(le16(e, 6)) << 32) | u64::from(le32(e, 8));
                if len == 0
                    || start.checked_add(len)? > self.sb.blocks_count
                    || out.len() > (1 << 22)
                {
                    return None;
                }
                out.push((lblk, len, start, uninit));
            } else {
                let leaf = (u64::from(le16(e, 8)) << 32) | u64::from(le32(e, 4));
                if *budget == 0 {
                    return None;
                }
                *budget -= 1;
                let blk = self.read_block(leaf)?;
                self.collect_extents(&blk, Some(depth - 1), need, out, budget)?;
            }
        }
        Some(())
    }

    fn map_block_pointers(&self, iblock: &[u8], need: u64) -> Option<Mapping> {
        let mut m = Mapping::default();
        let mut budget = 1u32 << 20;
        for i in 0..12 {
            if m.covered >= need {
                break;
            }
            self.map_pointer(u64::from(le32(iblock, i * 4)), 0, need, &mut m, &mut budget)?;
        }
        for (slot, level) in [(12, 1u32), (13, 2), (14, 3)] {
            if m.covered >= need {
                break;
            }
            self.map_pointer(
                u64::from(le32(iblock, slot * 4)),
                level,
                need,
                &mut m,
                &mut budget,
            )?;
        }
        m.hole_to(need);
        Some(m)
    }

    /// Maps one block pointer; `level` 0 is a data block, 1..=3 indirect blocks.
    fn map_pointer(
        &self,
        ptr: u64,
        level: u32,
        need: u64,
        m: &mut Mapping,
        budget: &mut u32,
    ) -> Option<()> {
        let per_block = self.sb.block_size / 4;
        let span = per_block.pow(level);
        let remaining = need - m.covered;
        if ptr == 0 {
            m.push(None, span.min(remaining));
            return Some(());
        }
        if ptr >= self.sb.blocks_count {
            return None;
        }
        if level == 0 {
            m.push(Some(ptr), 1);
            return Some(());
        }
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        let blk = self.read_block(ptr)?;
        for i in 0..per_block as usize {
            if m.covered >= need {
                break;
            }
            self.map_pointer(u64::from(le32(&blk, i * 4)), level - 1, need, m, budget)?;
        }
        Some(())
    }

    /// Calls `f(logical block, fs block, bytes)` for every block of a
    /// directory (no fs block for inline data).
    fn for_each_dir_buf(&self, dir: &Inode, f: &mut DirBufFn<'_>) {
        if dir.flags & FL_INLINE_DATA != 0 {
            // `i_block` starts with the parent's inode number; entries follow.
            f(0, None, &dir.iblock[4..]);
            if let Some(rest) = ibody_inline_attr(&dir.raw) {
                f(1, None, &rest);
            }
            return;
        }
        let Some(Resolved::Map(m)) = self.resolve(dir) else {
            return;
        };
        let mut l = 0u64;
        for (start, len) in m.runs {
            match start {
                None => l += len,
                Some(s) => {
                    for i in 0..len {
                        if let Some(b) = self.read_block(s + i) {
                            f(l, Some(s + i), &b);
                        }
                        l += 1;
                    }
                }
            }
        }
    }

    /// First `n` bytes of a file, zeros for holes.
    fn peek(&self, res: &Resolved, n: usize) -> Vec<u8> {
        match res {
            Resolved::Inline(d) => d[..n.min(d.len())].to_vec(),
            Resolved::Map(m) => match m.runs.first() {
                Some(&(Some(s), len)) => {
                    let take = (len * self.sb.block_size).min(n as u64) as usize;
                    self.dev
                        .read_at(s * self.sb.block_size, take)
                        .unwrap_or_default()
                }
                _ => vec![0; n],
            },
        }
    }

    // ---- directories

    fn rec_len(&self, raw: u16) -> usize {
        if self.sb.block_size < 65536 {
            usize::from(raw)
        } else if raw == 0 || raw == 65535 {
            65536
        } else {
            usize::from(raw & 0xFFFC) | (usize::from(raw & 3) << 16)
        }
    }

    /// Splits one directory block into live entries and removed ones found in
    /// the slack of live entries. `dx_root` is the first block of an indexed
    /// directory, whose `..` entry also covers the hash tree header.
    fn parse_dir_buf(&self, buf: &[u8], dx_root: bool, out: &mut DirBlock) {
        let mut p = 0usize;
        while p + 8 <= buf.len() {
            let ino = le32(buf, p);
            let rec = self.rec_len(le16(buf, p + 4));
            let name_len = usize::from(buf[p + 6]);
            let ftype = buf[p + 7];
            if rec < 8 || !rec.is_multiple_of(4) || p + rec > buf.len() || 8 + name_len > rec {
                break;
            }
            if name_len == 0 {
                // Unused block, checksum tail or a hash-tree node: no names.
                p += rec;
                continue;
            }
            let name = &buf[p + 8..p + 8 + name_len];
            let is_dotdot = name == b"..";
            if ino == 0 {
                // First entry of a block: removing it clears the inode number
                // but leaves the name.
                if self.deleted_name_ok(name, ftype) {
                    out.deleted.push(Dent {
                        ino: 0,
                        name: name.to_vec(),
                        ftype,
                    });
                }
            } else if ino > self.sb.inodes_count {
                break;
            } else if name != b"." && !is_dotdot {
                out.live.push(Dent {
                    ino,
                    name: name.to_vec(),
                    ftype,
                });
            }
            let actual = (8 + name_len + 3) & !3;
            if rec - actual >= 12 && !(dx_root && is_dotdot) {
                self.scan_slack(buf, p + actual, p + rec, out);
            }
            p += rec;
        }
    }

    /// True when `buf` is a well-formed directory block: entries that chain
    /// exactly to its end (a hash-tree node and the checksum tail do too).
    fn dir_chain_ok(&self, buf: &[u8]) -> bool {
        let mut p = 0usize;
        while p + 8 <= buf.len() {
            let rec = self.rec_len(le16(buf, p + 4));
            if rec < 8
                || !rec.is_multiple_of(4)
                || p + rec > buf.len()
                || 8 + usize::from(buf[p + 6]) > rec
            {
                return false;
            }
            p += rec;
        }
        p == buf.len()
    }

    fn deleted_name_ok(&self, name: &[u8], ftype: u8) -> bool {
        let type_ok = if self.has_filetype() {
            ftype <= 7
        } else {
            ftype == 0
        };
        type_ok
            && std::str::from_utf8(name).is_ok()
            && name != b"."
            && name != b".."
            && name.iter().all(|&c| c >= 0x20 && c != 0x7F && c != b'/')
    }

    /// Entries removed from a block live on inside the previous entry's
    /// `rec_len`. Walks that gap at 4-byte steps and keeps what is a plausible
    /// entry; a kept entry's own slack is searched too (older removals).
    fn scan_slack(&self, buf: &[u8], start: usize, end: usize, out: &mut DirBlock) {
        let mut q = start;
        while q + 12 <= end {
            let ino = le32(buf, q);
            let rec = self.rec_len(le16(buf, q + 4));
            let name_len = usize::from(buf[q + 6]);
            let ftype = buf[q + 7];
            let actual = (8 + name_len + 3) & !3;
            if ino >= self.sb.first_ino
                && ino <= self.sb.inodes_count
                && name_len >= 1
                && rec >= actual
                && rec.is_multiple_of(4)
                && q + rec <= end
                && self.deleted_name_ok(&buf[q + 8..q + 8 + name_len], ftype)
            {
                out.deleted.push(Dent {
                    ino,
                    name: buf[q + 8..q + 8 + name_len].to_vec(),
                    ftype,
                });
                q += actual;
            } else {
                q += 4;
            }
        }
    }

    // ---- journal

    /// Reads `n` journal blocks starting at journal block `l`.
    fn read_journal_range(&self, runs: &[(u64, u64, u64)], l: u64, n: u64) -> Option<Vec<u8>> {
        let bs = self.sb.block_size;
        let mut out = Vec::with_capacity((n * bs) as usize);
        let mut cur = l;
        while cur < l + n {
            let &(ls, ps, len) = runs.iter().find(|r| cur >= r.0 && cur < r.0 + r.2)?;
            let take = (l + n - cur).min(ls + len - cur);
            let part = self
                .dev
                .read_at((ps + cur - ls) * bs, (take * bs) as usize)
                .ok()?;
            if part.len() as u64 != take * bs {
                return None;
            }
            out.extend_from_slice(&part);
            cur += take;
        }
        Some(out)
    }

    /// A journaled copy of an inode-table block, escape flag undone.
    fn journal_block(&self, c: JCopy) -> Option<Rc<Vec<u8>>> {
        if let Some(b) = self.jcache.borrow().get(&c.jblock) {
            return Some(Rc::clone(b));
        }
        let n = self.jreads.get();
        if n >= JOURNAL_READ_BUDGET {
            return None;
        }
        self.jreads.set(n + 1);
        let j = self.journal.as_ref()?;
        let mut data = self.read_journal_range(&j.runs, c.jblock, 1)?;
        if c.escaped {
            data[..4].copy_from_slice(&JBD2_MAGIC.to_be_bytes());
        }
        let rc = Rc::new(data);
        let mut cache = self.jcache.borrow_mut();
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(c.jblock, Rc::clone(&rc));
        Some(rc)
    }

    /// Older copies of inode `ino` from the journal, newest first; stops at
    /// the first one `pred` accepts.
    fn find_in_journal<T>(&self, ino: u32, mut pred: impl FnMut(Inode) -> Option<T>) -> Option<T> {
        let j = self.journal.as_ref()?;
        let (blk, off) = self.inode_pos(ino)?;
        for &c in j.copies.get(&blk)? {
            let data = self.journal_block(c)?;
            let raw = data.get(off..off + self.sb.inode_size)?;
            if let Some(found) = Inode::parse(raw).and_then(&mut pred) {
                return Some(found);
            }
        }
        None
    }

    /// Older journaled copies of block `blk` (a folder block), newest first.
    fn journal_copies_of(&self, blk: u64) -> Vec<Rc<Vec<u8>>> {
        let Some(list) = self.journal.as_ref().and_then(|j| j.other_copies.get(&blk)) else {
            return Vec::new();
        };
        list.iter()
            .take(MAX_DIR_COPIES_PER_BLOCK)
            .filter_map(|&c| self.journal_block(c))
            .collect()
    }

    /// Where a deleted inode's data was, if it can still be found: the inode
    /// as it is now (when `current` is given), else its newest journaled copy
    /// that still described a file with data. Copies with generation
    /// `not_generation` are skipped (they belong to the inode's new owner).
    fn candidate(
        &self,
        ino: u32,
        current: Option<&Inode>,
        kind: Kind,
        not_generation: Option<u32>,
    ) -> Option<(Inode, Resolved, bool)> {
        let usable = |i: &Inode| -> Option<Resolved> {
            if !kind.accepts(i) || i.size == 0 {
                return None;
            }
            match self.resolve(i)? {
                Resolved::Map(m) if m.mapped == 0 => None,
                r => Some(r),
            }
        };
        if let Some(c) = current {
            if let Some(r) = usable(c) {
                return Some((c.clone(), r, false));
            }
        }
        self.find_in_journal(ino, |i| {
            if not_generation == Some(i.generation) {
                return None;
            }
            let r = usable(&i)?;
            Some((i, r, true))
        })
    }
}

// --------------------------------------------------------------- directories

#[derive(Debug, Clone)]
struct Dent {
    ino: u32,
    name: Vec<u8>,
    ftype: u8,
}

#[derive(Debug, Default)]
struct DirBlock {
    live: Vec<Dent>,
    deleted: Vec<Dent>,
}

fn join_path(prefix: &str, name: &[u8]) -> String {
    let n = String::from_utf8_lossy(name);
    if prefix.is_empty() {
        n.into_owned()
    } else {
        format!("{}/{}", prefix, n)
    }
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Extension of a nameless file from its first bytes.
fn sniff_ext(b: &[u8]) -> &'static str {
    match b {
        [0xFF, 0xD8, 0xFF, ..] => "jpg",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'%', b'P', b'D', b'F', ..] => "pdf",
        [b'P', b'K', 3, 4, ..] => "zip",
        [b'R', b'a', b'r', b'!', ..] => "rar",
        [b'7', b'z', 0xBC, 0xAF, ..] => "7z",
        [0x1F, 0x8B, ..] => "gz",
        [b'I', b'D', b'3', ..] => "mp3",
        [b'S', b'Q', b'L', b'i', ..] => "sqlite",
        [b'R', b'I', b'F', b'F', ..] if b.get(8..12) == Some(b"WEBP") => "webp",
        _ if b.get(4..8) == Some(b"ftyp") => "mp4",
        _ => "",
    }
}

// -------------------------------------------------------------------- journal

/// Tags of a jbd2 descriptor block: `(fs block, escaped)` for each journaled block.
fn parse_descriptor_tags(desc: &[u8], incompat: u32) -> Vec<(u64, bool)> {
    const SAME_UUID: u32 = 2;
    const LAST_TAG: u32 = 8;
    const ESCAPE: u32 = 1;
    let (is64, csum2, csum3) = (incompat & 2 != 0, incompat & 8 != 0, incompat & 0x10 != 0);
    let tag_bytes = if csum3 {
        16
    } else {
        let mut s = 12;
        if csum2 {
            s += 2;
        }
        if !is64 {
            s -= 4;
        }
        s
    };
    let end = if csum2 || csum3 {
        desc.len().saturating_sub(4)
    } else {
        desc.len()
    };
    let mut out = Vec::new();
    let mut off = 12;
    while off + tag_bytes <= end {
        let (lo, flags) = if csum3 {
            (be32(desc, off), be32(desc, off + 4))
        } else {
            (be32(desc, off), u32::from(be16(desc, off + 6)))
        };
        let hi = if is64 { be32(desc, off + 8) } else { 0 };
        out.push(((u64::from(hi) << 32) | u64::from(lo), flags & ESCAPE != 0));
        off += tag_bytes;
        if flags & SAME_UUID == 0 {
            off += 16;
        }
        if flags & LAST_TAG != 0 {
            break;
        }
    }
    out
}

/// The journal file's inode: inode `s_journal_inum`, or the copy of its block
/// map the superblock keeps.
fn journal_inode(fs: &Fs) -> Option<(Inode, Resolved)> {
    let sb = &fs.sb;
    let from_inode = fs
        .read_inode(sb.journal_inum)
        .filter(|i| i.size > 0)
        .and_then(|i| fs.resolve(&i).map(|r| (i, r)));
    if from_inode.is_some() {
        return from_inode;
    }
    if sb.jnl_backup_type != 1 {
        return None;
    }
    let mut iblock = [0u8; 60];
    for (i, w) in sb.jnl_blocks[..15].iter().enumerate() {
        iblock[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let inode = Inode {
        mode: 0x8000,
        size: u64::from(sb.jnl_blocks[16]) | (u64::from(sb.jnl_blocks[15]) << 32),
        links: 1,
        dtime: 0,
        mtime: 0,
        flags: if le16(&iblock, 0) == EXTENT_MAGIC {
            FL_EXTENTS
        } else {
            0
        },
        generation: 0,
        iblock,
        raw: Vec::new(),
    };
    let res = fs.resolve(&inode)?;
    Some((inode, res))
}

/// Indexes the journal's copies of inode-table blocks. Reads the journal
/// front to back (at most [`JOURNAL_SCAN_MAX`]) and follows descriptor blocks.
fn load_journal(
    fs: &Fs,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
    warnings: &mut Vec<String>,
) -> Option<Journal> {
    let sb = &fs.sb;
    if sb.compat & COMPAT_HAS_JOURNAL == 0 {
        return None;
    }
    if sb.journal_inum == 0 {
        if sb.journal_dev != 0 {
            warnings.push(
                "ext4 journal: an external journal is not supported; older copies of deleted files were not searched"
                    .to_string(),
            );
        }
        return None;
    }
    let bs = sb.block_size;
    let (_, res) = journal_inode(fs)?;
    let Resolved::Map(map) = res else {
        return None;
    };
    let mut runs = Vec::new();
    let mut l = 0u64;
    for (start, len) in &map.runs {
        if let Some(s) = start {
            runs.push((l, *s, *len));
        }
        l += len;
    }
    let jsb = fs.read_journal_range(&runs, 0, 1)?;
    if be32(&jsb, 0) != JBD2_MAGIC
        || !matches!(be32(&jsb, 4), 3 | 4)
        || u64::from(be32(&jsb, 12)) != bs
    {
        return None;
    }
    let incompat = if be32(&jsb, 4) == 4 {
        be32(&jsb, 40)
    } else {
        0
    };
    let first = u64::from(be32(&jsb, 20)).max(1);
    let mapped_blocks: u64 = runs.iter().map(|r| r.2).sum();
    let total = u64::from(be32(&jsb, 16)).min(mapped_blocks);
    let cap = JOURNAL_SCAN_MAX / bs;
    if total > cap {
        warnings.push(format!(
            "ext4 journal: only the first {} MiB of the journal were read",
            JOURNAL_SCAN_MAX >> 20
        ));
    }
    let end = total.min(cap);

    let chunk_blocks = ((4u64 << 20) / bs).max(1);
    let mut chunk: Vec<u8> = Vec::new();
    let mut chunk_start = 0u64;
    let mut copies: HashMap<u64, Vec<JCopy>> = HashMap::new();
    let mut other_copies: HashMap<u64, Vec<JCopy>> = HashMap::new();
    let mut other_total = 0usize;
    let mut j = first;
    let mut next_report = 0u64;
    while j < end {
        if j >= next_report {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            next_report = j + (16 << 20) / bs;
            progress_cb(ScanEvent::Progress {
                stage: "ext4 Journal".to_string(),
                fraction: 0.15 * (j as f32 / end.max(1) as f32),
                found_count: copies.len(),
                detail: format!("{}/{} MiB", (j * bs) >> 20, (end * bs) >> 20),
            });
        }
        let in_chunk = j >= chunk_start && ((j - chunk_start + 1) * bs) as usize <= chunk.len();
        if !in_chunk {
            chunk_start = j;
            let n = chunk_blocks.min(end - j);
            let Some(c) = fs.read_journal_range(&runs, j, n) else {
                break;
            };
            chunk = c;
        }
        let o = ((j - chunk_start) * bs) as usize;
        let blk = &chunk[o..o + bs as usize];
        if be32(blk, 0) == JBD2_MAGIC && be32(blk, 4) == 1 {
            let seq = be32(blk, 8);
            let tags = parse_descriptor_tags(blk, incompat);
            if j + tags.len() as u64 >= end {
                break;
            }
            for (k, (fs_block, escaped)) in tags.iter().enumerate() {
                let copy = JCopy {
                    seq,
                    jblock: j + 1 + k as u64,
                    escaped: *escaped,
                };
                if fs.is_itable_block(*fs_block) {
                    copies.entry(*fs_block).or_default().push(copy);
                } else if *fs_block < sb.blocks_count && other_total < MAX_OTHER_COPIES {
                    other_total += 1;
                    other_copies.entry(*fs_block).or_default().push(copy);
                }
            }
            j += 1 + tags.len() as u64;
        } else {
            j += 1;
        }
    }
    for v in copies.values_mut() {
        v.sort_unstable_by(|a, b| b.seq.cmp(&a.seq).then(b.jblock.cmp(&a.jblock)));
        v.truncate(MAX_COPIES_PER_BLOCK);
    }
    for v in other_copies.values_mut() {
        v.sort_unstable_by(|a, b| b.seq.cmp(&a.seq).then(b.jblock.cmp(&a.jblock)));
        v.truncate(MAX_DIR_COPIES_PER_BLOCK);
    }
    Some(Journal {
        runs,
        copies,
        other_copies,
    })
}

// ----------------------------------------------------------------------- scan

const ID_UNNAMED: u64 = 2_000_000_000_000;
const ID_NAME_ONLY: u64 = 3_000_000_000_000;

struct DirJob {
    ino: u32,
    path: String,
    /// The directory itself was deleted: every name in it is a deleted name.
    deleted: bool,
    inode: Option<Inode>,
}

struct Scan<'f, 'd> {
    fs: &'f Fs<'d>,
    include_existing: bool,
    index_names: bool,
    entries: Vec<RecoveredEntry>,
    next_id: u64,
    next_unnamed: u64,
    next_name_only: u64,
    /// Inodes a deleted name led to (their data is listed under that name).
    handled: HashSet<u32>,
    seen_deleted: HashSet<(u32, u32, Vec<u8>)>,
    seen_name_only: HashSet<String>,
    names_shown: usize,
    names_hidden: usize,
    from_journal: usize,
    encrypted: usize,
}

impl<'f, 'd> Scan<'f, 'd> {
    fn new(fs: &'f Fs<'d>, include_existing: bool, index_names: bool) -> Self {
        Scan {
            fs,
            include_existing,
            index_names,
            entries: Vec::new(),
            next_id: 1,
            next_unnamed: ID_UNNAMED,
            next_name_only: ID_NAME_ONLY,
            handled: HashSet::new(),
            seen_deleted: HashSet::new(),
            seen_name_only: HashSet::new(),
            names_shown: 0,
            names_hidden: 0,
            from_journal: 0,
            encrypted: 0,
        }
    }

    fn walk_tree(
        &mut self,
        cancel: &AtomicBool,
        progress_cb: &mut dyn FnMut(ScanEvent),
        warnings: &mut Vec<String>,
    ) {
        let total_dirs = self
            .fs
            .groups
            .iter()
            .map(|g| u64::from(g.used_dirs))
            .sum::<u64>()
            .max(1);
        let mut stack = vec![DirJob {
            ino: ROOT_INO,
            path: String::new(),
            deleted: false,
            inode: None,
        }];
        let mut visited: HashSet<u32> = HashSet::new();
        let mut done = 0u64;
        while let Some(job) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if !visited.insert(job.ino) {
                continue;
            }
            let inode = match job.inode.clone().or_else(|| self.fs.read_inode(job.ino)) {
                Some(i) if i.is_dir() => i,
                _ => {
                    if job.ino == ROOT_INO {
                        warnings.push(
                            "ext4: the root directory is unreadable; only inode-table results are listed"
                                .to_string(),
                        );
                    }
                    continue;
                }
            };
            if inode.flags & FL_ENCRYPT != 0 {
                self.encrypted += 1;
                continue;
            }
            self.read_dir(&job, &inode, &mut stack);
            done += 1;
            if done.is_multiple_of(64) {
                progress_cb(ScanEvent::Progress {
                    stage: "ext4".to_string(),
                    fraction: 0.15 + 0.45 * (done as f32 / total_dirs as f32).min(1.0),
                    found_count: self.entries.len(),
                    detail: format!("{} dirs", done),
                });
            }
        }
    }

    fn read_dir(&mut self, job: &DirJob, dir: &Inode, stack: &mut Vec<DirJob>) {
        let fs = self.fs;
        let indexed = dir.flags & FL_INDEX != 0;
        let mut block = DirBlock::default();
        let mut placed: Vec<(u64, u64)> = Vec::new();
        fs.for_each_dir_buf(dir, &mut |lblk, phys, buf| {
            fs.parse_dir_buf(buf, indexed && lblk == 0, &mut block);
            if let Some(p) = phys {
                placed.push((lblk, p));
            }
        });

        for d in &block.live {
            if job.deleted {
                self.handle_deleted(d, &job.path, stack);
                continue;
            }
            let rel = join_path(&job.path, &d.name);
            match d.ftype {
                2 => stack.push(DirJob {
                    ino: d.ino,
                    path: rel,
                    deleted: false,
                    inode: None,
                }),
                1 if self.include_existing => {
                    if let Some(i) = fs.read_inode(d.ino) {
                        self.existing_file(rel, d.ino, &i);
                    }
                }
                0 => {
                    if let Some(i) = fs.read_inode(d.ino) {
                        if i.is_dir() {
                            stack.push(DirJob {
                                ino: d.ino,
                                path: rel,
                                deleted: false,
                                inode: None,
                            });
                        } else if self.include_existing {
                            self.existing_file(rel, d.ino, &i);
                        }
                    }
                }
                _ => {}
            }
        }

        // A name that is live in this folder again was only rewritten.
        let live_names: HashSet<&[u8]> = if job.deleted {
            HashSet::new()
        } else {
            block.live.iter().map(|d| d.name.as_slice()).collect()
        };
        for d in &block.deleted {
            if live_names.contains(d.name.as_slice())
                || !self.seen_deleted.insert((job.ino, d.ino, d.name.clone()))
            {
                continue;
            }
            self.handle_deleted(d, &job.path, stack);
        }

        // Older copies of this folder's blocks in the journal still hold the
        // names a modern kernel wiped on delete.
        let mut now: HashSet<&[u8]> = block.live.iter().map(|d| d.name.as_slice()).collect();
        now.extend(block.deleted.iter().map(|d| d.name.as_slice()));
        let mut old = DirBlock::default();
        for (lblk, phys) in placed {
            for copy in fs.journal_copies_of(phys) {
                if fs.dir_chain_ok(&copy) {
                    fs.parse_dir_buf(&copy, indexed && lblk == 0, &mut old);
                }
            }
        }
        if dir.flags & FL_INLINE_DATA != 0 {
            // A small folder lives in its inode: its older copies are the
            // journal's copies of the inode-table block.
            let mut older: Vec<Inode> = Vec::new();
            fs.find_in_journal(job.ino, |i| {
                if i.is_dir() && i.flags & FL_INLINE_DATA != 0 && i.generation == dir.generation {
                    older.push(i);
                }
                None::<()>
            });
            for i in &older {
                fs.for_each_dir_buf(i, &mut |_, _, buf| {
                    if fs.dir_chain_ok(buf) {
                        fs.parse_dir_buf(buf, false, &mut old);
                    }
                });
            }
        }
        for d in old.live.iter().chain(&old.deleted) {
            if d.ino == 0
                || now.contains(d.name.as_slice())
                || !self.seen_deleted.insert((job.ino, d.ino, d.name.clone()))
            {
                continue;
            }
            self.handle_deleted(d, &job.path, stack);
        }
    }

    fn existing_file(&mut self, rel_path: String, ino: u32, inode: &Inode) {
        if !inode.is_reg() {
            return;
        }
        if inode.flags & FL_ENCRYPT != 0 {
            self.encrypted += 1;
            return;
        }
        let (health, payload) = if inode.size == 0 {
            (FileHealth::ZeroByte, FilePayload::Empty)
        } else {
            match self.fs.resolve(inode) {
                Some(Resolved::Inline(d)) => (FileHealth::Existing, FilePayload::Inline(d)),
                Some(Resolved::Map(m)) => (FileHealth::Existing, self.extents(m, inode.size)),
                None => (FileHealth::PartialOrCorrupted, FilePayload::Empty),
            }
        };
        let ext = ext_of(&rel_path);
        self.entries.push(RecoveredEntry {
            id: self.next_id,
            rel_path,
            category: FileCategory::from_ext(&ext),
            ext,
            size: inode.size,
            modified_unix: inode.mtime,
            fs_kind: FileSystemKind::Ext4,
            health,
            source: EntrySource::Ext4Inode(ino),
            payload,
        });
        self.next_id += 1;
    }

    fn extents(&self, m: Mapping, size: u64) -> FilePayload {
        FilePayload::Extents {
            runs: m.runs,
            unit_bytes: self.fs.sb.block_size,
            file_size: size,
            compressed: false,
            compression_unit_bytes: 0,
        }
    }

    /// A name from the slack of a directory block (or a name in a deleted folder).
    fn handle_deleted(&mut self, d: &Dent, dir_path: &str, stack: &mut Vec<DirJob>) {
        if !matches!(d.ftype, 0..=2) {
            return;
        }
        let rel = join_path(dir_path, &d.name);
        if d.ino == 0 {
            // The inode number was cleared with the entry: nothing to follow.
            if d.ftype != 2 && self.index_names {
                self.name_only(rel, 0, 0, 0);
            }
            return;
        }
        let fs = self.fs;
        let kind = match d.ftype {
            1 => Kind::Reg,
            2 => Kind::Dir,
            _ => Kind::Any,
        };
        self.handled.insert(d.ino);
        let cur = fs.read_inode(d.ino);
        let live = cur.as_ref().is_some_and(|c| fs.inode_live(d.ino, c));
        // A live inode with this number was reused (or the name moved): only
        // an older journal copy from before its current owner can be ours.
        let found = if live {
            fs.candidate(d.ino, None, kind, cur.as_ref().map(|c| c.generation))
        } else {
            fs.candidate(d.ino, cur.as_ref(), kind, None)
        };
        match found {
            Some((inode, res, from_journal)) if inode.is_dir() => {
                let free = match &res {
                    Resolved::Map(m) => !fs.any_allocated(&m.runs),
                    Resolved::Inline(_) => true,
                };
                if free {
                    stack.push(DirJob {
                        ino: d.ino,
                        path: rel,
                        deleted: true,
                        inode: Some(inode),
                    });
                    self.from_journal += usize::from(from_journal);
                }
            }
            Some((inode, res, from_journal)) => {
                let id = self.next_id;
                self.next_id += 1;
                let e = self.deleted_entry(rel, d.ino, &inode, res, from_journal, id);
                self.entries.push(e);
            }
            None if live => self.names_hidden += 1,
            None if d.ftype != 2 && self.index_names => {
                let (size, mtime) = cur
                    .filter(|c| c.is_reg())
                    .map_or((0, 0), |c| (c.size, c.mtime));
                self.name_only(rel, size, mtime, d.ino);
            }
            None => {}
        }
    }

    fn name_only(&mut self, rel_path: String, size: u64, mtime: i64, ino: u32) {
        if !self.seen_name_only.insert(rel_path.clone()) {
            return;
        }
        let ext = ext_of(&rel_path);
        let entry = RecoveredEntry {
            id: self.next_name_only,
            rel_path,
            category: FileCategory::from_ext(&ext),
            ext,
            size,
            modified_unix: mtime,
            fs_kind: FileSystemKind::Ext4,
            health: FileHealth::NameOnly,
            source: EntrySource::Ext4Inode(ino),
            payload: FilePayload::Empty,
        };
        self.next_name_only += 1;
        if crate::core::shadow::is_name_only_noise(&entry) {
            self.names_hidden += 1;
        } else {
            self.names_shown += 1;
            self.entries.push(entry);
        }
    }

    /// The listing entry of a deleted file whose data location is known.
    fn deleted_entry(
        &mut self,
        rel_path: String,
        ino: u32,
        inode: &Inode,
        res: Resolved,
        from_journal: bool,
        id: u64,
    ) -> RecoveredEntry {
        let fs = self.fs;
        let bs = fs.sb.block_size;
        let (health, payload) = match &res {
            Resolved::Inline(d) => {
                let h = if d.iter().all(|&b| b == 0) {
                    FileHealth::LikelyTrimmedZero
                } else {
                    FileHealth::Resident
                };
                (h, FilePayload::Inline(d.clone()))
            }
            Resolved::Map(m) => {
                let health = if fs.any_allocated(&m.runs) {
                    FileHealth::Overwritten
                } else if m.mapped < inode.size.div_ceil(bs) {
                    FileHealth::PartialOrCorrupted
                } else {
                    let first = fs.peek(&res, inode.size.min(4096) as usize);
                    if !first.is_empty() && first.iter().all(|&b| b == 0) {
                        FileHealth::LikelyTrimmedZero
                    } else {
                        FileHealth::Intact
                    }
                };
                (health, self.extents(m.clone(), inode.size))
            }
        };
        self.from_journal += usize::from(from_journal);
        let ext = ext_of(&rel_path);
        RecoveredEntry {
            id,
            rel_path,
            category: FileCategory::from_ext(&ext),
            ext,
            size: inode.size,
            modified_unix: inode.mtime,
            fs_kind: FileSystemKind::Ext4,
            health,
            source: if from_journal {
                EntrySource::Ext4Journal(ino)
            } else {
                EntrySource::Ext4Inode(ino)
            },
            payload,
        }
    }

    /// Deleted regular files no directory entry led to: freed inodes whose
    /// data location is still known (now or from the journal).
    fn unnamed_pass(&mut self, cancel: &AtomicBool, progress_cb: &mut dyn FnMut(ScanEvent)) {
        let fs = self.fs;
        let isz = fs.sb.inode_size;
        let ipg = fs.sb.inodes_per_group;
        let groups = fs.groups.len() as u64;
        let step = ((4usize << 20) / isz).max(1);
        for g in 0..groups {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            progress_cb(ScanEvent::Progress {
                stage: "ext4 Inodes".to_string(),
                fraction: 0.6 + 0.4 * (g as f32 / groups as f32),
                found_count: self.entries.len(),
                detail: format!("{}/{}", g, groups),
            });
            let d = fs.groups[g as usize];
            if !fs.group_ok(g) || (fs.has_group_csum() && d.flags & GD_INODE_UNINIT != 0) {
                continue;
            }
            let used = if fs.has_group_csum() {
                ipg.saturating_sub(u64::from(d.itable_unused))
            } else {
                ipg
            };
            let mut idx = 0u64;
            while idx < used {
                let n = (step as u64).min(used - idx);
                let at = d.inode_table * fs.sb.block_size + idx * isz as u64;
                let Ok(buf) = fs.dev.read_at(at, n as usize * isz) else {
                    break;
                };
                for (k, raw) in buf.chunks_exact(isz).enumerate() {
                    let ino = (g * ipg + idx + k as u64 + 1) as u32;
                    self.unnamed_inode(ino, raw);
                }
                idx += n;
            }
        }
    }

    fn unnamed_inode(&mut self, ino: u32, raw: &[u8]) {
        let fs = self.fs;
        // Cheap pre-filter on the raw header: freed regular file.
        if ino < fs.sb.first_ino
            || le16(raw, 0) & 0xF000 != 0x8000
            || (le32(raw, 0x14) == 0 && le16(raw, 0x1A) != 0)
            || self.handled.contains(&ino)
            || fs.inode_allocated(ino)
        {
            return;
        }
        let Some(cur) = Inode::parse(raw) else {
            return;
        };
        let Some((inode, res, from_journal)) = fs.candidate(ino, Some(&cur), Kind::Reg, None)
        else {
            return;
        };
        let head = fs.peek(&res, 16);
        let ext = sniff_ext(&head);
        let rel = if ext.is_empty() {
            format!("_ext4_inodes/inode_{}", ino)
        } else {
            format!("_ext4_inodes/inode_{}.{}", ino, ext)
        };
        let id = self.next_unnamed;
        self.next_unnamed += 1;
        let e = self.deleted_entry(rel, ino, &inode, res, from_journal, id);
        // No name and no data left: nothing to offer.
        if e.health != FileHealth::Overwritten {
            self.entries.push(e);
        }
    }
}

/// Scans an ext2/3/4 volume: files by name from the directory tree (when
/// `include_existing`), deleted names, and deleted files found only through
/// their inode. With `index_names`, deleted names whose data is gone are
/// listed as name-only.
pub fn scan_ext4(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    index_names: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let mut fs = Fs::open(dev.as_ref())?;
    let mut warnings = Vec::new();
    if let Some(b) = fs.backup {
        warnings.push(if b.sb_damaged {
            format!(
                "Primary superblock damaged; using backup from group {}",
                b.group
            )
        } else {
            format!(
                "Primary group descriptors damaged; using backup from group {}",
                b.group
            )
        });
    }
    if fs.truncated {
        warnings.push(
            "ext4: the device is smaller than the file system; the missing part was not scanned"
                .to_string(),
        );
    }
    if fs.sb.incompat & INCOMPAT_RECOVER != 0 {
        warnings.push(
            "ext4: the file system was not cleanly unmounted (its journal was not replayed); results may be out of date"
                .to_string(),
        );
    }

    let journal = load_journal(&fs, cancel, progress_cb, &mut warnings);
    fs.journal = journal;

    let mut scan = Scan::new(&fs, include_existing, index_names);
    scan.walk_tree(cancel, progress_cb, &mut warnings);
    if !cancel.load(Ordering::Relaxed) {
        scan.unnamed_pass(cancel, progress_cb);
    }

    if scan.names_shown > 0 || scan.names_hidden > 0 {
        warnings.push(format!(
            "Name-only entries from ext4 directories: {} shown, {} hidden (system/cache files) (their data is gone)",
            scan.names_shown, scan.names_hidden
        ));
    }
    if scan.from_journal > 0 {
        warnings.push(format!(
            "ext4 journal: {} files recovered from older copies of their inodes",
            scan.from_journal
        ));
    }
    if scan.encrypted > 0 {
        warnings.push(format!(
            "ext4: {} encrypted files or folders were skipped",
            scan.encrypted
        ));
    }
    if fs.jreads.get() >= JOURNAL_READ_BUDGET {
        warnings.push(
            "ext4 journal: lookup limit reached; some older copies were not checked".to_string(),
        );
    }
    if scan.entries.is_empty() {
        warnings.push("No deleted ext2/3/4 entries found; try Deep Carving.".to_string());
    }
    Ok((scan.entries, warnings))
}

// ---------------------------------------------------------------- free space

/// Sets bits `[start, start + n)`.
fn set_bits(bm: &mut [u8], start: u64, n: u64) {
    for bit in start..start + n {
        if let Some(b) = bm.get_mut((bit / 8) as usize) {
            *b |= 1 << (bit % 8);
        }
    }
}

/// ORs the first `nbits` bits of `src` into `dst` starting at bit `at`.
fn copy_bits(dst: &mut [u8], at: u64, src: &[u8], nbits: u64) {
    let shift = (at % 8) as u32;
    let base = (at / 8) as usize;
    let mut put = |k: usize, v: u8| {
        if let Some(b) = dst.get_mut(base + k) {
            *b |= v << shift;
        }
        if shift > 0 {
            if let Some(b) = dst.get_mut(base + k + 1) {
                *b |= v >> (8 - shift);
            }
        }
    };
    let full = (nbits / 8) as usize;
    for (k, &v) in src.iter().take(full).enumerate() {
        put(k, v);
    }
    let rest = (nbits % 8) as u32;
    if rest > 0 {
        if let Some(&v) = src.get(full) {
            put(full, v & ((1u16 << rest) - 1) as u8);
        }
    }
}

/// Block size and the in-use map of an ext volume (bit `n` = block `n`, from
/// the start of the volume). Metadata and unreadable groups count as in use.
pub fn volume_allocation(vol: &dyn BlockDevice) -> Option<(u64, Vec<u8>)> {
    let fs = Fs::open(vol).ok()?;
    let bs = fs.sb.block_size;
    let total = fs.sb.blocks_count.min(vol.total_size() / bs);
    let mut bitmap = vec![0u8; total.div_ceil(8) as usize];
    set_bits(&mut bitmap, 0, fs.sb.first_data_block.min(total));
    for g in 0..fs.groups.len() as u64 {
        let first = fs.group_first_block(g);
        if first >= total {
            break;
        }
        let nbits = fs.sb.blocks_per_group.min(total - first);
        match fs.group_bitmap(g) {
            Some(bits) => copy_bits(&mut bitmap, first, &bits, nbits),
            None => set_bits(&mut bitmap, first, nbits),
        }
    }
    Some((bs, bitmap))
}

#[cfg(test)]
mod tests;
