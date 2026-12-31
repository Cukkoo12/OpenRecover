//! APFS: lists the volumes of a container and finds deleted files.
//!
//! APFS never writes over metadata in place: a changed node of a volume's
//! file system tree is written to a new block, and the old one is only freed.
//! So a deleted file's records (its inode, name and extents) stay in
//! - the trees of older checkpoints the container still keeps,
//! - the volume's snapshots,
//! - old tree nodes left in free space, which "find files from before a
//!   format" reads the whole container for.
//!
//! Each copy carries its transaction number; the newest copy of a file wins.
//! Encrypted volumes (FileVault) are skipped.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

const OBJ_NX_SUPERBLOCK: u32 = 0x1;
const OBJ_BTREE: u32 = 0x2;
const OBJ_BTREE_NODE: u32 = 0x3;
const OBJ_CHECKPOINT_MAP: u32 = 0xc;
const OBJ_FS: u32 = 0xd;
const SUB_FSTREE: u32 = 0xe;
const OBJ_PHYSICAL: u32 = 0x4000_0000;

const BTNODE_ROOT: u16 = 0x1;
const BTNODE_LEAF: u16 = 0x2;
const BTNODE_FIXED: u16 = 0x4;

const TYPE_SNAP_METADATA: u64 = 1;
const TYPE_INODE: u64 = 3;
const TYPE_FILE_EXTENT: u64 = 8;
const TYPE_DIR_REC: u64 = 9;

const ROOT_DIR: u64 = 2;
const PRIVATE_DIR: u64 = 3;
const S_IFMT: u16 = 0o170000;
const S_IFDIR: u16 = 0o040000;
const S_IFREG: u16 = 0o100000;
const UF_COMPRESSED: u32 = 0x20;
const FS_UNENCRYPTED: u64 = 0x1;
const INCOMPAT_SEALED: u64 = 0x20;
/// Inode extended fields.
const XF_NAME: u8 = 4;
const XF_DSTREAM: u8 = 8;
/// Records kept from old nodes found by reading the whole container.
const MAX_OLD_RECORDS: usize = 4_000_000;

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("APFS: {msg}"))
}

/// The Fletcher-64 checksum APFS keeps in the first 8 bytes of an object.
fn fletcher64(block: &[u8]) -> u64 {
    const M: u64 = 0xFFFF_FFFF;
    let (mut s1, mut s2) = (0u64, 0u64);
    for w in block[8..].as_chunks::<4>().0 {
        s1 = (s1 + u64::from(u32::from_le_bytes(*w))) % M;
        s2 = (s2 + s1) % M;
    }
    let c1 = M - ((s1 + s2) % M);
    let c2 = M - ((s1 + c1) % M);
    (c2 << 32) | c1
}

fn checksum_ok(block: &[u8]) -> bool {
    block.len() >= 64 && le64(block, 0) == fletcher64(block) && le64(block, 0) != 0
}

fn obj_type(b: &[u8]) -> u32 {
    le32(b, 24) & 0xFFFF
}

/// Whether `boot` (the start of a volume) is an APFS container superblock.
pub fn is_apfs_container(boot: &[u8]) -> bool {
    boot.len() >= 512 && obj_type(boot) == OBJ_NX_SUPERBLOCK && &boot[32..36] == b"NXSB"
}

// ---------------------------------------------------------------- B-tree nodes

/// A key's start and length, and its value's (none for a deleted value).
type Entry = (usize, usize, Option<(usize, usize)>);

/// One B-tree node: its key/value pairs as byte ranges into `raw`.
struct Node {
    raw: Vec<u8>,
    level: u16,
    xid: u64,
    kvs: Vec<Entry>,
}

impl Node {
    /// `fixed`: key and value sizes of a tree with fixed-size entries.
    fn parse(raw: Vec<u8>, fixed: (usize, usize)) -> Option<Node> {
        let size = raw.len();
        if size < 4096 || !matches!(obj_type(&raw), OBJ_BTREE | OBJ_BTREE_NODE) {
            return None;
        }
        let flags = le16(&raw, 32);
        let level = le16(&raw, 34);
        let nkeys = le32(&raw, 36) as usize;
        let (toff, tlen) = (usize::from(le16(&raw, 40)), usize::from(le16(&raw, 42)));
        let entry = if flags & BTNODE_FIXED != 0 { 4 } else { 8 };
        if nkeys * entry > tlen || 56 + toff + tlen > size {
            return None;
        }
        let keys = 56 + toff + tlen;
        let vals_end = size - if flags & BTNODE_ROOT != 0 { 40 } else { 0 };
        let mut kvs = Vec::with_capacity(nkeys);
        for i in 0..nkeys {
            let e = 56 + toff + entry * i;
            let (k, kl, v, vl) = if entry == 4 {
                let vl = if level > 0 { 8 } else { fixed.1 };
                (usize::from(le16(&raw, e)), fixed.0, le16(&raw, e + 2), vl)
            } else {
                (
                    usize::from(le16(&raw, e)),
                    usize::from(le16(&raw, e + 2)),
                    le16(&raw, e + 4),
                    usize::from(le16(&raw, e + 6)),
                )
            };
            let ks = keys + k;
            if ks + kl > vals_end || kl < 8 {
                return None;
            }
            let val = if v == 0xFFFF {
                None
            } else {
                let vs = vals_end.checked_sub(usize::from(v))?;
                if vs < keys || vs + vl > vals_end {
                    return None;
                }
                Some((vs, vl))
            };
            kvs.push((ks, kl, val));
        }
        Some(Node {
            xid: le64(&raw, 16),
            raw,
            level,
            kvs,
        })
    }

    fn key(&self, i: usize) -> &[u8] {
        let (s, l, _) = self.kvs[i];
        &self.raw[s..s + l]
    }

    fn val(&self, i: usize) -> Option<&[u8]> {
        self.kvs[i].2.map(|(s, l)| &self.raw[s..s + l])
    }
}

// ---------------------------------------------------------------- container

struct Checkpoint {
    xid: u64,
    nx: Vec<u8>,
    /// Ephemeral objects: oid -> (block, size).
    map: HashMap<u64, (u64, u32)>,
}

struct Container<'a> {
    dev: &'a dyn BlockDevice,
    bs: u64,
    blocks: u64,
    /// Newest first.
    checkpoints: Vec<Checkpoint>,
}

impl<'a> Container<'a> {
    fn open(dev: &'a dyn BlockDevice) -> io::Result<Container<'a>> {
        let b0 = dev.read_at(0, 4096)?;
        if !is_apfs_container(&b0) {
            return Err(bad("no container superblock"));
        }
        let bs = u64::from(le32(&b0, 36));
        if !(4096..=65536).contains(&bs) || !bs.is_power_of_two() {
            return Err(bad("bad block size"));
        }
        let mut c = Container {
            dev,
            bs,
            blocks: le64(&b0, 40).min(dev.total_size() / bs),
            checkpoints: Vec::new(),
        };
        let first = if bs == 4096 {
            b0
        } else {
            c.block(0).unwrap_or_default()
        };
        let desc_base = le64(&first, 112);
        let desc_blocks = le32(&first, 104);
        let mut maps: HashMap<u64, HashMap<u64, (u64, u32)>> = HashMap::new();
        // A descriptor area kept as a tree (top bit) is rare: use block 0 then.
        if desc_blocks & 0x8000_0000 == 0 {
            for i in 0..u64::from(desc_blocks.min(65536)) {
                let Some(b) = c.block(desc_base.saturating_add(i)) else {
                    continue;
                };
                if !checksum_ok(&b) {
                    continue;
                }
                let xid = le64(&b, 16);
                match obj_type(&b) {
                    OBJ_NX_SUPERBLOCK if &b[32..36] == b"NXSB" => c.checkpoints.push(Checkpoint {
                        xid,
                        nx: b,
                        map: HashMap::new(),
                    }),
                    OBJ_CHECKPOINT_MAP => {
                        let n = (le32(&b, 36) as usize).min((b.len() - 40) / 40);
                        let m = maps.entry(xid).or_default();
                        for k in 0..n {
                            let e = 40 + 40 * k;
                            m.insert(le64(&b, e + 24), (le64(&b, e + 32), le32(&b, e + 8)));
                        }
                    }
                    _ => {}
                }
            }
        }
        if c.checkpoints.is_empty() && checksum_ok(&first) {
            c.checkpoints.push(Checkpoint {
                xid: le64(&first, 16),
                nx: first,
                map: HashMap::new(),
            });
        }
        if c.checkpoints.is_empty() {
            return Err(bad("no valid checkpoint"));
        }
        for cp in &mut c.checkpoints {
            cp.map = maps.remove(&cp.xid).unwrap_or_default();
        }
        c.checkpoints.sort_by_key(|cp| std::cmp::Reverse(cp.xid));
        c.checkpoints.dedup_by_key(|cp| cp.xid);
        Ok(c)
    }

    fn block(&self, n: u64) -> Option<Vec<u8>> {
        if n >= self.blocks {
            return None;
        }
        let b = self.dev.read_at(n * self.bs, self.bs as usize).ok()?;
        (b.len() == self.bs as usize).then_some(b)
    }

    /// A physical object, if its checksum holds.
    fn object(&self, n: u64) -> Option<Vec<u8>> {
        self.block(n).filter(|b| checksum_ok(b))
    }

    fn node(&self, n: u64, fixed: (usize, usize)) -> Option<Node> {
        Node::parse(self.object(n)?, fixed)
    }

    /// Every entry of an object map: oid -> [(xid, block)], xids ascending.
    fn load_omap(&self, omap: u64) -> Option<Omap> {
        let om = self.object(omap)?;
        let root = le64(&om, 48);
        let mut out: HashMap<u64, Vec<(u64, u64)>> = HashMap::new();
        let mut stack = vec![root];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) || seen.len() > 1_000_000 {
                continue;
            }
            let Some(node) = self.node(n, (16, 16)) else {
                continue;
            };
            for i in 0..node.kvs.len() {
                let (k, Some(v)) = (node.key(i), node.val(i)) else {
                    continue;
                };
                if node.level > 0 {
                    stack.push(le64(v, 0));
                } else if v.len() >= 16 && k.len() >= 16 {
                    // Flag 1: deleted mapping.
                    if le32(v, 0) & 1 == 0 {
                        out.entry(le64(k, 0))
                            .or_default()
                            .push((le64(k, 8), le64(v, 8)));
                    }
                }
            }
        }
        for v in out.values_mut() {
            v.sort_unstable();
        }
        Some(Omap(out))
    }

    /// The space manager's in-use map of the newest checkpoint (bit n =
    /// block n, least significant bit first), if it can be read.
    fn allocation(&self) -> Option<Vec<u8>> {
        let cp = &self.checkpoints[0];
        let sm_oid = le64(&cp.nx, 152);
        let &(at, size) = cp.map.get(&sm_oid)?;
        // Tens of blocks on the biggest disks.
        if size > 64 << 20 {
            return None;
        }
        let mut sm = Vec::new();
        for i in 0..u64::from(size).div_ceil(self.bs).max(1) {
            sm.extend(self.block(at.saturating_add(i))?);
        }
        if !checksum_ok(&sm[..self.bs as usize]) && !checksum_ok(&sm) {
            return None;
        }
        let blocks_per_chunk = u64::from(le32(&sm, 36));
        let chunks_per_cib = le32(&sm, 40) as usize;
        let (cib_count, cab_count) = (le32(&sm, 48 + 16) as usize, le32(&sm, 48 + 20) as usize);
        let addr_off = le32(&sm, 48 + 32) as usize;
        let addrs = |n: usize| -> Option<Vec<u64>> {
            (0..n)
                .map(|i| {
                    sm.get(addr_off + 8 * i..addr_off + 8 * i + 8)
                        .map(|b| le64(b, 0))
                })
                .collect()
        };
        let cibs: Vec<u64> = if cab_count > 0 {
            let mut v = Vec::new();
            for cab in addrs(cab_count)? {
                let b = self.object(cab)?;
                let n = (le32(&b, 36) as usize).min((b.len() - 40) / 8);
                v.extend((0..n).map(|i| le64(&b, 40 + 8 * i)));
            }
            v
        } else {
            addrs(cib_count)?
        };
        let mut map = vec![0u8; self.blocks.div_ceil(8) as usize];
        for cib in cibs {
            let b = self.object(cib)?;
            let n = (le32(&b, 36) as usize).min(chunks_per_cib);
            for k in 0..n {
                let e = 40 + 32 * k;
                if e + 32 > b.len() {
                    break;
                }
                let first = le64(&b, e + 8);
                let count = u64::from(le32(&b, e + 16)).min(blocks_per_chunk);
                let free = le32(&b, e + 20);
                let bitmap = le64(&b, e + 24);
                if bitmap == 0 {
                    // No bitmap: a chunk with no free block is all in use.
                    if free == 0 {
                        set_range(&mut map, first, count);
                    }
                    continue;
                }
                let bits = self.block(bitmap)?;
                for i in 0..count {
                    if bits[(i / 8) as usize] & (1 << (i % 8)) != 0 {
                        set_range(&mut map, first.saturating_add(i), 1);
                    }
                }
            }
        }
        Some(map)
    }
}

fn set_range(map: &mut [u8], first: u64, n: u64) {
    for b in first..first.saturating_add(n) {
        if let Some(v) = map.get_mut((b / 8) as usize) {
            *v |= 1 << (b % 8);
        }
    }
}

struct Omap(HashMap<u64, Vec<(u64, u64)>>);

impl Omap {
    /// The block of `oid` as of transaction `xid`.
    fn get(&self, oid: u64, xid: u64) -> Option<u64> {
        let v = self.0.get(&oid)?;
        let i = v.partition_point(|e| e.0 <= xid);
        (i > 0).then(|| v[i - 1].1)
    }
}

// ---------------------------------------------------------------- file system records

#[derive(Clone, Debug)]
struct Inode {
    id: u64,
    parent: u64,
    private_id: u64,
    mtime_ns: u64,
    mode: u16,
    bsd_flags: u32,
    name: Option<String>,
    size: u64,
    xid: u64,
}

#[derive(Clone, Debug)]
struct Extent {
    len: u64,
    phys: u64,
    xid: u64,
}

/// File system records gathered from some set of tree nodes.
#[derive(Default)]
struct Records {
    inodes: HashMap<u64, Inode>,
    /// file id -> (parent, name), from directory entries.
    names: HashMap<u64, (u64, String, u64)>,
    /// private id -> logical offset -> extent.
    extents: HashMap<u64, BTreeMap<u64, Extent>>,
    count: usize,
}

impl Records {
    fn add_leaf(&mut self, node: &Node) {
        for i in 0..node.kvs.len() {
            let (k, Some(v)) = (node.key(i), node.val(i)) else {
                continue;
            };
            self.add(k, v, node.xid);
        }
    }

    fn add(&mut self, k: &[u8], v: &[u8], xid: u64) {
        let head = le64(k, 0);
        let (id, kind) = (head & ((1 << 60) - 1), head >> 60);
        match kind {
            TYPE_INODE if v.len() >= 92 => {
                if self.inodes.get(&id).is_some_and(|i| i.xid >= xid) {
                    return;
                }
                let (name, size) = inode_xfields(v);
                self.count += 1;
                self.inodes.insert(
                    id,
                    Inode {
                        id,
                        parent: le64(v, 0),
                        private_id: le64(v, 8),
                        mtime_ns: le64(v, 24),
                        mode: le16(v, 80),
                        bsd_flags: le32(v, 68),
                        name,
                        size: size.unwrap_or(0),
                        xid,
                    },
                );
            }
            TYPE_DIR_REC if v.len() >= 18 => {
                let Some(name) = drec_name(k) else { return };
                let file = le64(v, 0);
                if self.names.get(&file).is_some_and(|n| n.2 >= xid) {
                    return;
                }
                self.count += 1;
                self.names.insert(file, (id, name, xid));
            }
            TYPE_FILE_EXTENT if k.len() >= 16 && v.len() >= 16 => {
                let logical = le64(k, 8);
                let len = le64(v, 0) & 0x00FF_FFFF_FFFF_FFFF;
                if len == 0 {
                    return;
                }
                let m = self.extents.entry(id).or_default();
                if m.get(&logical).is_some_and(|e| e.xid >= xid) {
                    return;
                }
                self.count += 1;
                m.insert(
                    logical,
                    Extent {
                        len,
                        phys: le64(v, 8),
                        xid,
                    },
                );
            }
            _ => {}
        }
    }

    /// Takes in `other`'s records where they are newer.
    fn merge(&mut self, other: Records) {
        for (id, i) in other.inodes {
            if self.inodes.get(&id).is_none_or(|have| have.xid < i.xid) {
                self.inodes.insert(id, i);
            }
        }
        for (id, n) in other.names {
            if self.names.get(&id).is_none_or(|have| have.2 < n.2) {
                self.names.insert(id, n);
            }
        }
        for (id, m) in other.extents {
            let have = self.extents.entry(id).or_default();
            for (l, e) in m {
                if have.get(&l).is_none_or(|h| h.xid < e.xid) {
                    have.insert(l, e);
                }
            }
        }
    }
}

/// The inode's name and data size from its extended fields.
fn inode_xfields(v: &[u8]) -> (Option<String>, Option<u64>) {
    let (mut name, mut size) = (None, None);
    if v.len() < 96 {
        return (name, size);
    }
    let n = usize::from(le16(v, 92));
    let mut data = 96 + 4 * n;
    for i in 0..n {
        let h = 96 + 4 * i;
        if h + 4 > v.len() {
            break;
        }
        let (t, len) = (v[h], usize::from(le16(v, h + 2)));
        if data + len > v.len() {
            break;
        }
        let d = &v[data..data + len];
        match t {
            XF_NAME => {
                let s = d.split(|&c| c == 0).next().unwrap_or(d);
                name = std::str::from_utf8(s).ok().map(str::to_string);
            }
            XF_DSTREAM if len >= 8 => size = Some(le64(d, 0)),
            _ => {}
        }
        data += len.next_multiple_of(8);
    }
    (name, size)
}

/// A directory entry's name: hashed keys (length in the low 10 bits) or the
/// plain form (16-bit length).
fn drec_name(k: &[u8]) -> Option<String> {
    let text = |s: &[u8]| {
        let s = s.split(|&c| c == 0).next().unwrap_or(s);
        std::str::from_utf8(s)
            .ok()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    if k.len() >= 12 {
        let n = (le32(k, 8) & 0x3FF) as usize;
        if k.len() == 12 + n {
            return text(&k[12..]);
        }
    }
    if k.len() >= 10 {
        let n = usize::from(le16(k, 8));
        if k.len() == 10 + n {
            return text(&k[10..]);
        }
    }
    None
}

// ---------------------------------------------------------------- volumes

struct Volume {
    name: String,
    omap: Omap,
    root_oid: u64,
    physical_tree: bool,
    fext_tree: Option<u64>,
    snap_tree: u64,
    encrypted: bool,
}

impl<'a> Container<'a> {
    /// The volume superblock of `fs_oid` as of a checkpoint.
    fn volume(&self, cp: &Checkpoint, fs_oid: u64) -> Option<Volume> {
        let omap = self.load_omap(le64(&cp.nx, 160))?;
        let sb = self.object(omap.get(fs_oid, cp.xid)?)?;
        self.volume_from(&sb)
    }

    fn volume_from(&self, sb: &[u8]) -> Option<Volume> {
        if obj_type(sb) != OBJ_FS || &sb[32..36] != b"APSB" {
            return None;
        }
        let raw_name = &sb[704..960];
        let name = String::from_utf8_lossy(raw_name.split(|&c| c == 0).next().unwrap_or(raw_name))
            .into_owned();
        let incompat = le64(sb, 56);
        let fext = le64(sb, 1032);
        Some(Volume {
            name,
            omap: self.load_omap(le64(sb, 128))?,
            root_oid: le64(sb, 136),
            physical_tree: le32(sb, 116) & OBJ_PHYSICAL != 0,
            fext_tree: (incompat & INCOMPAT_SEALED != 0 && fext != 0).then_some(fext),
            snap_tree: le64(sb, 152),
            encrypted: le64(sb, 264) & FS_UNENCRYPTED == 0,
        })
    }

    /// The leaf records of a volume's tree as of transaction `xid`.
    /// `done` holds blocks already read (identical in every tree they are in).
    fn walk(
        &self,
        vol: &Volume,
        root_oid: u64,
        xid: u64,
        done: &mut HashSet<u64>,
        out: &mut Records,
    ) {
        let resolve = |oid: u64| {
            if vol.physical_tree {
                Some(oid)
            } else {
                vol.omap.get(oid, xid)
            }
        };
        let mut stack: Vec<u64> = resolve(root_oid).into_iter().collect();
        while let Some(at) = stack.pop() {
            if !done.insert(at) {
                continue;
            }
            let Some(node) = self.node(at, (0, 0)) else {
                continue;
            };
            if le32(&node.raw, 28) != SUB_FSTREE {
                continue;
            }
            if node.level == 0 {
                out.add_leaf(&node);
            } else {
                for i in 0..node.kvs.len() {
                    if let Some(v) = node.val(i).filter(|v| v.len() >= 8) {
                        if let Some(c) = resolve(le64(v, 0)) {
                            stack.push(c);
                        }
                    }
                }
            }
        }
        // Sealed volumes keep file extents in a tree of their own.
        if let Some(fext) = vol.fext_tree {
            let mut stack = vec![fext];
            while let Some(at) = stack.pop() {
                if !done.insert(at) {
                    continue;
                }
                let Some(node) = self.node(at, (16, 16)) else {
                    continue;
                };
                for i in 0..node.kvs.len() {
                    let (k, Some(v)) = (node.key(i), node.val(i)) else {
                        continue;
                    };
                    if node.level > 0 {
                        stack.push(le64(v, 0));
                    } else if v.len() >= 16 {
                        let mut key = [0u8; 16];
                        key[..8].copy_from_slice(
                            &(le64(k, 0) | (TYPE_FILE_EXTENT << 60)).to_le_bytes(),
                        );
                        key[8..].copy_from_slice(&k[8..16]);
                        out.add(&key, v, node.xid);
                    }
                }
            }
        }
    }

    /// Snapshots of a volume: (xid, root tree oid).
    fn snapshots(&self, vol: &Volume) -> Vec<(u64, u64)> {
        let mut out = Vec::new();
        let mut stack = vec![vol.snap_tree];
        let mut seen = HashSet::new();
        while let Some(at) = stack.pop() {
            if at == 0 || !seen.insert(at) {
                continue;
            }
            let Some(node) = self.node(at, (0, 0)) else {
                continue;
            };
            for i in 0..node.kvs.len() {
                let (k, Some(v)) = (node.key(i), node.val(i)) else {
                    continue;
                };
                if node.level > 0 {
                    stack.push(le64(v, 0));
                } else if le64(k, 0) >> 60 == TYPE_SNAP_METADATA && v.len() >= 16 {
                    let xid = le64(k, 0) & ((1 << 60) - 1);
                    if let Some(sb) = self.object(le64(v, 8)) {
                        if obj_type(&sb) == OBJ_FS {
                            out.push((xid, le64(&sb, 136)));
                        }
                    }
                }
            }
        }
        out
    }
}

// ---------------------------------------------------------------- old nodes

/// File system tree leaves found by reading the whole container (the
/// "before a format" pass): old nodes the copy-on-write left in free space.
pub struct OldNodes {
    bs: u64,
    records: Records,
    nodes: usize,
    full: bool,
}

impl OldNodes {
    pub fn new(dev: &dyn BlockDevice) -> Option<OldNodes> {
        let b0 = dev.read_at(0, 4096).ok()?;
        let bs = u64::from(le32(&b0, 36));
        let ok = (4096..=65536).contains(&bs) && bs.is_power_of_two();
        (is_apfs_container(&b0) && ok).then(|| OldNodes {
            bs,
            records: Records::default(),
            nodes: 0,
            full: false,
        })
    }

    pub fn feed(&mut self, off: u64, buf: &[u8], len: usize) {
        let bs = self.bs as usize;
        let mut at = ((off.next_multiple_of(self.bs) - off) as usize).min(buf.len());
        while at + bs <= buf.len() && at < len {
            let b = &buf[at..at + bs];
            at += bs;
            if !matches!(obj_type(b), OBJ_BTREE | OBJ_BTREE_NODE) || le32(b, 28) != SUB_FSTREE {
                continue;
            }
            if le16(b, 34) != 0 || le16(b, 32) & BTNODE_LEAF == 0 || !checksum_ok(b) {
                continue;
            }
            if self.records.count >= MAX_OLD_RECORDS {
                self.full = true;
                continue;
            }
            if let Some(node) = Node::parse(b.to_vec(), (0, 0)) {
                self.nodes += 1;
                self.records.add_leaf(&node);
            }
        }
    }
}

// ---------------------------------------------------------------- scan

fn progress(cb: &mut dyn FnMut(ScanEvent), fraction: f32, found: usize, detail: String) {
    cb(ScanEvent::Progress {
        stage: "APFS".to_string(),
        fraction,
        found_count: found,
        detail,
    });
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn clean(name: &str) -> String {
    name.chars()
        .map(|c| if c == '/' || c.is_control() { '_' } else { c })
        .collect()
}

/// Folder path of a directory id, from the folders known (live first).
fn folder_path(id: u64, dirs: &HashMap<u64, (u64, String)>) -> String {
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    let mut id = id;
    while id != ROOT_DIR && id > 1 {
        if !seen.insert(id) || parts.len() > 256 {
            break;
        }
        match dirs.get(&id) {
            Some((parent, name)) => {
                parts.push(clean(name));
                id = *parent;
            }
            None => {
                parts.push(format!("Folder_{id}"));
                parts.push("_Orphaned".to_string());
                break;
            }
        }
    }
    parts.reverse();
    parts.join("/")
}

/// Lists an APFS container: deleted files of its volumes, and their other
/// files when `include_existing`. `old` holds the nodes found by reading the
/// whole container, when that was asked for.
pub fn scan_apfs(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    old: Option<OldNodes>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let c = Container::open(dev.as_ref())?;
    let mut warnings = Vec::new();
    let newest = &c.checkpoints[0];
    let fs_oids: Vec<u64> = (0..100)
        .map(|i| le64(&newest.nx, 184 + 8 * i))
        .filter(|&o| o != 0)
        .collect();
    let alloc = c.allocation();
    if alloc.is_none() {
        warnings.push("APFS: the space map could not be read; deleted files are not checked for being overwritten".to_string());
    }
    let multi = fs_oids.len() > 1;
    let mut entries = Vec::new();
    let mut next_id = 1u64;
    let mut old = old;
    let (mut compressed, mut from_old_nodes, mut from_history) = (0usize, 0usize, 0usize);
    let mut seen_deleted: HashSet<(u64, u64)> = HashSet::new();
    let mut readable = false;

    for (vi, &fs_oid) in fs_oids.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(vol) = c.volume(newest, fs_oid) else {
            warnings.push(format!("APFS: volume {} could not be read", vi + 1));
            continue;
        };
        progress(
            progress_cb,
            vi as f32 / fs_oids.len() as f32,
            entries.len(),
            vol.name.clone(),
        );
        if vol.encrypted {
            warnings.push(format!(
                "APFS: volume \"{}\" is encrypted (FileVault) and was skipped",
                vol.name
            ));
            continue;
        }
        readable = true;
        let mut done = HashSet::new();
        let mut live = Records::default();
        c.walk(&vol, vol.root_oid, newest.xid, &mut done, &mut live);
        // Older states: checkpoints still kept, then snapshots.
        let mut history = Records::default();
        for cp in &c.checkpoints[1..] {
            if let Some(v) = c.volume(cp, fs_oid) {
                if !v.encrypted {
                    c.walk(&v, v.root_oid, cp.xid, &mut done, &mut history);
                }
            }
        }
        for (xid, root) in c.snapshots(&vol) {
            c.walk(&vol, root, xid, &mut done, &mut history);
        }
        // Old nodes go with the only volume, or with the volume whose live
        // folders they name most; here: with the first unencrypted volume
        // that has the files' folders, else the first one.
        let mut extra = Records::default();
        if let Some(o) = old.as_mut() {
            let fits = !multi
                || o.records
                    .inodes
                    .values()
                    .filter(|i| live.inodes.contains_key(&i.parent))
                    .count()
                    * 2
                    > o.records.inodes.len();
            if fits || vi + 1 == fs_oids.len() {
                extra = std::mem::take(&mut o.records);
            }
        }

        // Folders: live ones, then older copies.
        let mut dirs: HashMap<u64, (u64, String)> = HashMap::new();
        for recs in [&extra, &history, &live] {
            for i in recs.inodes.values() {
                if i.mode & S_IFMT == S_IFDIR {
                    let name = i
                        .name
                        .clone()
                        .or_else(|| recs.names.get(&i.id).map(|n| n.1.clone()));
                    if let Some(name) = name {
                        dirs.insert(i.id, (i.parent, name));
                    }
                }
            }
        }
        let prefix = if multi {
            format!("{}/", clean(&vol.name))
        } else {
            String::new()
        };
        let in_use = |b: u64| {
            alloc
                .as_ref()
                .and_then(|m| m.get((b / 8) as usize))
                .is_some_and(|v| v & (1 << (b % 8)) != 0)
        };

        let mut push = |i: &Inode,
                        recs_ext: &HashMap<u64, BTreeMap<u64, Extent>>,
                        name: String,
                        deleted: bool,
                        entries: &mut Vec<RecoveredEntry>| {
            if i.bsd_flags & UF_COMPRESSED != 0 {
                compressed += 1;
                return;
            }
            let size = i.size;
            let mut runs = Vec::new();
            let mut pos = 0u64;
            let mut gap = false;
            let mut overwritten = false;
            if let Some(m) = recs_ext.get(&i.private_id) {
                for (&logical, e) in m {
                    if pos >= size {
                        break;
                    }
                    if logical > pos {
                        runs.push((None, (logical - pos).div_ceil(c.bs)));
                        gap = true;
                    } else if logical < pos {
                        continue;
                    }
                    let n = e.len.div_ceil(c.bs);
                    if e.phys == 0 {
                        runs.push((None, n));
                    } else {
                        overwritten |=
                            deleted && (e.phys..e.phys.saturating_add(n).min(c.blocks)).any(in_use);
                        runs.push((Some(e.phys), n));
                    }
                    pos = logical.saturating_add(e.len);
                }
            }
            let complete = pos >= size;
            let health = if size == 0 {
                FileHealth::ZeroByte
            } else if !complete || (deleted && gap) {
                FileHealth::PartialOrCorrupted
            } else if !deleted {
                FileHealth::Existing
            } else if overwritten {
                FileHealth::Overwritten
            } else {
                FileHealth::Intact
            };
            let folder = folder_path(i.parent, &dirs);
            let rel_path = if folder.is_empty() {
                format!("{prefix}{}", clean(&name))
            } else {
                format!("{prefix}{folder}/{}", clean(&name))
            };
            let ext = ext_of(&rel_path);
            let payload = if size == 0 || runs.is_empty() {
                FilePayload::Empty
            } else {
                FilePayload::Extents {
                    runs,
                    unit_bytes: c.bs,
                    file_size: size,
                    compressed: false,
                    compression_unit_bytes: 0,
                }
            };
            entries.push(RecoveredEntry {
                id: next_id,
                rel_path,
                category: FileCategory::from_ext(&ext),
                ext,
                size,
                modified_unix: (i.mtime_ns / 1_000_000_000) as i64,
                fs_kind: FileSystemKind::Apfs,
                health,
                source: EntrySource::Apfs(i.id),
                payload,
            });
            next_id += 1;
        };

        let name_of = |i: &Inode, recs: &Records| {
            i.name
                .clone()
                .or_else(|| recs.names.get(&i.id).map(|n| n.1.clone()))
                .unwrap_or_else(|| format!("file_{}", i.id))
        };
        if include_existing {
            let mut ids: Vec<&Inode> = live
                .inodes
                .values()
                .filter(|i| i.mode & S_IFMT == S_IFREG && i.parent != PRIVATE_DIR)
                .collect();
            ids.sort_by_key(|i| i.id);
            for i in ids {
                push(i, &live.extents, name_of(i, &live), false, &mut entries);
            }
        }
        // Deleted: files of older states and old nodes not in the live tree.
        let mut older = history;
        let extra_ids: HashSet<u64> = extra.inodes.keys().copied().collect();
        older.merge(extra);
        let mut gone: Vec<&Inode> = older
            .inodes
            .values()
            .filter(|i| i.mode & S_IFMT == S_IFREG && !live.inodes.contains_key(&i.id))
            .collect();
        gone.sort_by_key(|i| i.id);
        for i in gone {
            if !seen_deleted.insert((vi as u64, i.id)) {
                continue;
            }
            if extra_ids.contains(&i.id) {
                from_old_nodes += 1;
            } else {
                from_history += 1;
            }
            let name = name_of(i, &older);
            push(i, &older.extents, name, true, &mut entries);
        }
    }

    if from_history > 0 {
        warnings.push(format!(
            "APFS: {from_history} deleted files found in older checkpoints and snapshots"
        ));
    }
    if let Some(o) = &old {
        if from_old_nodes > 0 || o.nodes > 0 {
            warnings.push(format!(
                "APFS: {from_old_nodes} deleted files found in {} old tree nodes",
                o.nodes
            ));
        }
        if o.full {
            warnings.push("APFS: too many old tree nodes; some were not read".to_string());
        }
    } else if readable {
        warnings.push(
            "APFS: deleted files are mostly in old tree nodes in free space; \"Find files from before a format\" reads the whole drive for them"
                .to_string(),
        );
    }
    if compressed > 0 {
        warnings.push(format!(
            "APFS: {compressed} files compressed by macOS were skipped"
        ));
    }
    Ok((entries, warnings))
}

/// Block size and the in-use map of an APFS container (bit `n` = block `n`,
/// least significant bit first).
pub fn volume_allocation(dev: &dyn BlockDevice) -> Option<(u64, Vec<u8>)> {
    let c = Container::open(dev).ok()?;
    Some((c.bs, c.allocation()?))
}

#[cfg(test)]
mod tests;
