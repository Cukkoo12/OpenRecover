//! HFS+ and HFSX (Mac OS Extended): lists a volume's files and finds deleted
//! ones.
//!
//! Deleting a file takes its records out of the catalog B-tree. What is left:
//! - the journal (on by default on macOS) keeps whole copies of the catalog
//!   nodes written in recent transactions, with the records as they were;
//! - a node whose records moved down keeps its old end in its free space;
//! - a node freed when the tree shrank keeps all its old records.
//!
//! Those copies give the deleted file's name, folder, size, dates and the
//! blocks of its data, which are read where they were if nothing has taken
//! them since.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

mod nfc_table;

/// Seconds from 1904-01-01 (HFS+ dates, GMT) to 1970-01-01.
const HFS_EPOCH: i64 = 2_082_844_800;
const ROOT_FOLDER: u32 = 2;
/// Catalog node ids of the system files, for their extents overflow records.
const CATALOG_FILE_ID: u32 = 4;
const ALLOCATION_FILE_ID: u32 = 6;
const FIRST_USER_ID: u32 = 16;
/// The journal is read for old catalog nodes up to this size.
const MAX_JOURNAL: u64 = 1 << 30;
/// BSD flag of a file whose data is compressed into its resource fork.
const UF_COMPRESSED: u8 = 0x20;

fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
}

fn be64(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes(b[o..o + 8].try_into().unwrap())
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("HFS+: {msg}"))
}

/// An HFS+ ("H+") or HFSX ("HX") volume header (the 512 bytes at offset 1024).
pub fn is_hfs_plus_header(vh: &[u8]) -> bool {
    if vh.len() < 512 {
        return false;
    }
    let version = be16(vh, 2);
    let block = be32(vh, 40);
    let ok_sig = (&vh[0..2] == b"H+" && version == 4) || (&vh[0..2] == b"HX" && version == 5);
    ok_sig && block >= 512 && block.is_power_of_two() && be32(vh, 44) > 0
}

/// Where the HFS+ volume starts on `dev`: 0, or inside an HFS wrapper (older
/// Macs and some disk images put the volume inside a classic HFS one).
fn volume_base(dev: &dyn BlockDevice) -> Option<u64> {
    let b = dev.read_at(1024, 512).ok()?;
    if is_hfs_plus_header(&b) {
        return Some(0);
    }
    // Classic HFS master directory block with an embedded HFS+ volume.
    if b.len() >= 130 && &b[0..2] == b"BD" && &b[124..126] == b"H+" {
        let block = u64::from(be32(&b, 20));
        let first = u64::from(be16(&b, 28)) * 512;
        let base = first + u64::from(be16(&b, 126)) * block;
        let inner = dev.read_at(base + 1024, 512).ok()?;
        return is_hfs_plus_header(&inner).then_some(base);
    }
    None
}

/// Whether `boot` (the first 4 KiB of a volume) holds an HFS+ volume header,
/// directly or inside an HFS wrapper.
pub fn looks_like_hfs_plus(boot: &[u8]) -> bool {
    boot.len() >= 1536
        && (is_hfs_plus_header(&boot[1024..1536])
            || (&boot[1024..1026] == b"BD" && &boot[1148..1150] == b"H+"))
}

// ---------------------------------------------------------------- volume

/// A fork's extents in allocation blocks: `(first block, blocks)`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Fork {
    size: u64,
    total_blocks: u64,
    runs: Vec<(u64, u64)>,
}

impl Fork {
    fn parse(b: &[u8]) -> Fork {
        let mut runs = Vec::new();
        for k in 0..8 {
            let (start, count) = (be32(b, 16 + 8 * k), be32(b, 20 + 8 * k));
            if count == 0 {
                break;
            }
            runs.push((u64::from(start), u64::from(count)));
        }
        Fork {
            size: be64(b, 0),
            total_blocks: u64::from(be32(b, 12)),
            runs,
        }
    }

    fn blocks_in_runs(&self) -> u64 {
        self.runs.iter().map(|r| r.1).sum()
    }
}

struct Vol<'a> {
    dev: &'a dyn BlockDevice,
    base: u64,
    block: u64,
    total_blocks: u64,
    alloc: Fork,
    extents: Fork,
    catalog: Fork,
    /// Journal buffer: offset on the volume and size.
    journal: Option<(u64, u64)>,
}

impl<'a> Vol<'a> {
    fn open(dev: &'a dyn BlockDevice) -> io::Result<Vol<'a>> {
        let base = volume_base(dev).ok_or_else(|| bad("no volume header"))?;
        let vh = dev.read_at(base + 1024, 512)?;
        let block = u64::from(be32(&vh, 40));
        let mut vol = Vol {
            dev,
            base,
            block,
            total_blocks: u64::from(be32(&vh, 44)),
            alloc: Fork::parse(&vh[112..192]),
            extents: Fork::parse(&vh[192..272]),
            catalog: Fork::parse(&vh[272..352]),
            journal: None,
        };
        // Journaled (attribute bit 13): the journal info block says where.
        if be32(&vh, 4) & (1 << 13) != 0 {
            let jib = u64::from(be32(&vh, 12));
            if let Ok(j) = dev.read_at(base + jib * block, 52) {
                if j.len() >= 52 && be32(&j, 0) & 1 != 0 {
                    let (off, size) = (be64(&j, 36), be64(&j, 44));
                    if size > 0 && off.saturating_add(size) <= vol.total_blocks * block {
                        vol.journal = Some((off, size));
                    }
                }
            }
        }
        // System files with more than eight extents continue in the extents
        // overflow file.
        let more = |vol: &Vol, id: u32, fork: &Fork| {
            if fork.blocks_in_runs() >= fork.total_blocks {
                return Vec::new();
            }
            Tree::open(vol, vol.extents.clone())
                .map(|t| t.overflow(id, fork.blocks_in_runs()))
                .unwrap_or_default()
        };
        let cat_more = more(&vol, CATALOG_FILE_ID, &vol.catalog);
        let alloc_more = more(&vol, ALLOCATION_FILE_ID, &vol.alloc);
        vol.catalog.runs.extend(cat_more);
        vol.alloc.runs.extend(alloc_more);
        if vol.catalog.runs.is_empty() {
            return Err(bad("the catalog file has no extents"));
        }
        Ok(vol)
    }

    /// Reads `len` bytes at byte `off` of a fork.
    fn read_fork(&self, fork: &Fork, mut off: u64, len: usize) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        let mut at = 0u64;
        for &(start, count) in &fork.runs {
            let run_len = count * self.block;
            while out.len() < len && off < at + run_len {
                let within = off - at;
                let n = ((run_len - within) as usize).min(len - out.len());
                let dev_off = self.base + start * self.block + within;
                let b = self.dev.read_at(dev_off, n).ok()?;
                if b.len() < n {
                    return None;
                }
                out.extend_from_slice(&b);
                off += n as u64;
            }
            at += run_len;
            if out.len() == len {
                return Some(out);
            }
        }
        None
    }

    /// The allocation bitmap, as stored (bit 7 of byte 0 is block 0).
    fn allocation(&self) -> Option<Vec<u8>> {
        let len = self.total_blocks.div_ceil(8) as usize;
        self.read_fork(&self.alloc, 0, len)
    }
}

// ---------------------------------------------------------------- B-trees

const LEAF: i8 = -1;

struct Tree<'v, 'a> {
    vol: &'v Vol<'a>,
    fork: Fork,
    node_size: usize,
    total_nodes: u32,
    first_leaf: u32,
}

impl<'v, 'a> Tree<'v, 'a> {
    fn open(vol: &'v Vol<'a>, fork: Fork) -> io::Result<Self> {
        let head = vol
            .read_fork(&fork, 0, 512)
            .ok_or_else(|| bad("cannot read a B-tree header"))?;
        // Node descriptor (14 bytes), then the header record.
        if head[8] != 1 {
            return Err(bad("not a B-tree header node"));
        }
        let node_size = usize::from(be16(&head, 14 + 18));
        if !(512..=32768).contains(&node_size) || !node_size.is_power_of_two() {
            return Err(bad("bad B-tree node size"));
        }
        let total_nodes = be32(&head, 14 + 22);
        let fit = (fork.blocks_in_runs() * vol.block / node_size as u64) as u32;
        Ok(Tree {
            vol,
            fork,
            node_size,
            total_nodes: total_nodes.min(fit),
            first_leaf: be32(&head, 14 + 10),
        })
    }

    fn node(&self, n: u32) -> Option<Vec<u8>> {
        if n >= self.total_nodes {
            return None;
        }
        self.vol.read_fork(
            &self.fork,
            u64::from(n) * self.node_size as u64,
            self.node_size,
        )
    }

    /// Node numbers of the leaf chain, first to last.
    fn leaf_chain(&self) -> Vec<u32> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut n = self.first_leaf;
        while n != 0 && seen.insert(n) {
            let Some(node) = self.node(n) else { break };
            if node[8] as i8 != LEAF {
                break;
            }
            out.push(n);
            n = be32(&node, 0);
        }
        out
    }

    /// Extents overflow records of fork 0 of `file_id`, from block `from` of
    /// the file on, in order.
    fn overflow(&self, file_id: u32, from: u64) -> Vec<(u64, u64)> {
        let mut found: Vec<(u32, Vec<(u64, u64)>)> = Vec::new();
        for n in self.leaf_chain() {
            let Some(node) = self.node(n) else { continue };
            for (s, e) in records(&node).unwrap_or_default() {
                let r = &node[s..e];
                if r.len() < 12 + 64 || be16(r, 0) != 10 || r[2] != 0 || be32(r, 4) != file_id {
                    continue;
                }
                let start = be32(r, 8);
                let runs = (0..8)
                    .map(|k| {
                        (
                            u64::from(be32(r, 12 + 8 * k)),
                            u64::from(be32(r, 16 + 8 * k)),
                        )
                    })
                    .take_while(|r| r.1 > 0)
                    .collect();
                found.push((start, runs));
            }
        }
        found.sort_by_key(|f| f.0);
        let mut out = Vec::new();
        let mut next = from;
        for (start, runs) in found {
            if u64::from(start) != next {
                continue;
            }
            for r in runs {
                next += r.1;
                out.push(r);
            }
        }
        out
    }
}

/// Byte ranges of a node's records, from its offset table, if the table is
/// sound.
fn records(node: &[u8]) -> Option<Vec<(usize, usize)>> {
    let size = node.len();
    let n = usize::from(be16(node, 10));
    if n == 0 || 14 + n * 2 > size {
        return None;
    }
    let off = |i: usize| usize::from(be16(node, size - 2 * (i + 1)));
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (s, e) = (off(i), off(i + 1));
        if s < 14 || e <= s || e > size - 2 * (n + 1) {
            return None;
        }
        out.push((s, e));
    }
    Some(out)
}

/// A node that looks like a catalog leaf: kind leaf, height 1, a sound table.
fn is_leaf_node(node: &[u8]) -> bool {
    node.len() >= 512 && node[8] as i8 == LEAF && node[9] == 1 && records(node).is_some()
}

// ---------------------------------------------------------------- catalog records

#[derive(Clone, Debug, PartialEq)]
enum CatRec {
    Folder {
        parent: u32,
        name: String,
        id: u32,
    },
    File(FileRec),
    /// A folder's or file's thread: its id, parent and name.
    Thread {
        id: u32,
        parent: u32,
        name: String,
        folder: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct FileRec {
    parent: u32,
    name: String,
    id: u32,
    mtime: u32,
    fork: Fork,
    compressed: bool,
    /// A hard link: the number of its `iNode<n>` file.
    link: Option<u32>,
}

/// Catalog key: parent id and name, and the record's data after it.
fn parse_key(r: &[u8]) -> Option<(u32, String, &[u8])> {
    if r.len() < 8 {
        return None;
    }
    let klen = usize::from(be16(r, 0));
    let nlen = usize::from(be16(r, 6));
    if !(6..=516).contains(&klen) || klen != 6 + 2 * nlen || r.len() < 2 + klen + 2 {
        return None;
    }
    let units: Vec<u16> = (0..nlen).map(|i| be16(r, 8 + 2 * i)).collect();
    let name = String::from_utf16(&units).ok()?;
    Some((be32(r, 2), name, &r[2 + klen..]))
}

/// One catalog leaf record; strict, as it is also tried on leftover bytes.
fn parse_record(r: &[u8], vol_blocks: u64) -> Option<CatRec> {
    let (parent, name, d) = parse_key(r)?;
    match be16(d, 0) {
        1 if d.len() >= 88 && !name.is_empty() && parent > 0 => {
            let id = be32(d, 8);
            (id >= ROOT_FOLDER).then_some(CatRec::Folder { parent, name, id })
        }
        2 if d.len() >= 248 && !name.is_empty() && parent > 0 => {
            let id = be32(d, 8);
            if id < FIRST_USER_ID {
                return None;
            }
            let fork = Fork::parse(&d[88..168]);
            let in_vol = fork.runs.iter().all(|&(s, c)| s + c <= vol_blocks);
            let fits = fork.size <= fork.total_blocks * 65536 * 1024;
            if !in_vol || !fits || fork.blocks_in_runs() > fork.total_blocks {
                return None;
            }
            let link = (&d[48..56] == b"hlnkhfs+").then(|| be32(d, 44));
            Some(CatRec::File(FileRec {
                parent,
                name,
                id,
                mtime: be32(d, 16),
                compressed: d[41] & UF_COMPRESSED != 0,
                fork,
                link,
            }))
        }
        k @ (3 | 4) if name.is_empty() && d.len() >= 10 => {
            let n = usize::from(be16(d, 8));
            if d.len() < 10 + 2 * n || n == 0 || n > 255 {
                return None;
            }
            let units: Vec<u16> = (0..n).map(|i| be16(d, 10 + 2 * i)).collect();
            Some(CatRec::Thread {
                id: parent,
                parent: be32(d, 4),
                name: String::from_utf16(&units).ok()?,
                folder: k == 3,
            })
        }
        _ => None,
    }
}

/// Records left in a node's free space: tried at every even offset.
fn leftover_records(node: &[u8], vol_blocks: u64) -> Vec<CatRec> {
    let Some(recs) = records(node) else {
        return Vec::new();
    };
    let n = recs.len();
    let from = recs.last().map_or(14, |r| r.1);
    let to = node.len() - 2 * (n + 1);
    let mut out = Vec::new();
    let mut at = from;
    while at + 8 < to {
        if let Some(rec) = parse_record(&node[at..to], vol_blocks) {
            out.push(rec);
        }
        at += 2;
    }
    out
}

// ---------------------------------------------------------------- names

/// Composes a name HFS+ stored decomposed (NFD), so "é" is one character
/// again and the name looks as it did on the Mac.
fn compose(s: &str) -> String {
    use nfc_table::PAIRS;
    let find = |a: u32, b: u32| {
        // Hangul syllables compose by arithmetic.
        const S: u32 = 0xAC00;
        const L: u32 = 0x1100;
        const V: u32 = 0x1161;
        const T: u32 = 0x11A7;
        if (L..L + 19).contains(&a) && (V..V + 21).contains(&b) {
            return Some(S + ((a - L) * 21 + (b - V)) * 28);
        }
        if (S..S + 11172).contains(&a) && (a - S).is_multiple_of(28) && (T + 1..T + 28).contains(&b)
        {
            return Some(a + (b - T));
        }
        PAIRS
            .binary_search_by(|p| (p.0, p.1).cmp(&(a, b)))
            .ok()
            .map(|i| PAIRS[i].2)
    };
    let mut out: Vec<u32> = Vec::with_capacity(s.len());
    // Marks after the last starter that did not compose with it stay.
    let mut starter: Option<usize> = None;
    let mut blocked = false;
    for c in s.chars().map(u32::from) {
        if let (Some(i), false) = (starter, blocked) {
            if let Some(m) = find(out[i], c) {
                if out.len() == i + 1 {
                    out[i] = m;
                    continue;
                }
            }
        }
        let is_mark = (0x300..0x370).contains(&c) || (0x1160..0x11FF).contains(&c);
        if is_mark && starter.is_some() {
            blocked = true;
        } else {
            starter = Some(out.len());
            blocked = false;
        }
        out.push(c);
    }
    out.into_iter().filter_map(char::from_u32).collect()
}

/// A name as a path part: composed; "/" (shown as ":" on the Mac) and control
/// characters replaced.
fn clean_name(name: &str) -> String {
    compose(name)
        .chars()
        .map(|c| if c == '/' || c.is_control() { '_' } else { c })
        .collect()
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- scan

/// Where a record copy was found, for the warnings.
#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Leftover,
    FreeNode,
    Journal,
}

struct Found {
    rec: FileRec,
    from: Origin,
}

struct Scan {
    /// Folder id -> (parent, name), live and deleted.
    folders: HashMap<u32, (u32, String)>,
    live_files: Vec<FileRec>,
    live_ids: HashSet<u32>,
    live_folders: HashSet<u32>,
    /// Deleted files by id: the copy with the newest date.
    deleted: HashMap<u32, Found>,
    /// `iNode<n>` files of hard links, by n.
    inodes: HashMap<u32, FileRec>,
    private_dir: Option<u32>,
}

impl Scan {
    fn new() -> Self {
        Scan {
            folders: HashMap::new(),
            live_files: Vec::new(),
            live_ids: HashSet::new(),
            live_folders: HashSet::new(),
            deleted: HashMap::new(),
            inodes: HashMap::new(),
            private_dir: None,
        }
    }

    fn live(&mut self, rec: CatRec) {
        match rec {
            CatRec::Folder { parent, name, id } => {
                if parent == ROOT_FOLDER && name.starts_with("\0\0\0\0HFS+ Private") {
                    self.private_dir = Some(id);
                }
                self.live_folders.insert(id);
                self.folders.insert(id, (parent, name));
            }
            CatRec::File(f) => {
                self.live_ids.insert(f.id);
                self.live_files.push(f);
            }
            CatRec::Thread { .. } => {}
        }
    }

    fn old(&mut self, rec: CatRec, from: Origin) {
        match rec {
            CatRec::Folder { parent, name, id } => {
                self.folders.entry(id).or_insert((parent, name));
            }
            CatRec::Thread {
                id,
                parent,
                name,
                folder: true,
            } => {
                self.folders.entry(id).or_insert((parent, name));
            }
            CatRec::Thread { .. } => {}
            CatRec::File(f) => {
                if self.live_ids.contains(&f.id) {
                    return;
                }
                let newer = |old: &Found| {
                    (f.mtime, f.fork.size, f.fork.runs.len())
                        > (old.rec.mtime, old.rec.fork.size, old.rec.fork.runs.len())
                };
                match self.deleted.get(&f.id) {
                    Some(old) if !newer(old) => {}
                    _ => {
                        self.deleted.insert(f.id, Found { rec: f, from });
                    }
                }
            }
        }
    }

    /// `folder/sub` of a folder id ("" for the root).
    fn folder_path(&self, mut id: u32) -> String {
        let mut parts = Vec::new();
        let mut seen = HashSet::new();
        while id != ROOT_FOLDER {
            if !seen.insert(id) || parts.len() > 256 {
                break;
            }
            match self.folders.get(&id) {
                Some((parent, name)) => {
                    parts.push(clean_name(name));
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
}

fn progress(cb: &mut dyn FnMut(ScanEvent), done: u64, total: u64, found: usize) {
    cb(ScanEvent::Progress {
        stage: "HFS+".to_string(),
        fraction: (done as f32 / total.max(1) as f32).min(1.0),
        found_count: found,
        detail: String::new(),
    });
}

/// Lists an HFS+ / HFSX volume: its deleted files, and its other files when
/// `include_existing`.
pub fn scan_hfs(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let vol = Vol::open(dev.as_ref())?;
    let cat = Tree::open(&vol, vol.catalog.clone())?;
    let ext_tree = Tree::open(&vol, vol.extents.clone()).ok();
    let mut warnings = Vec::new();
    if vol.catalog.blocks_in_runs() < vol.catalog.total_blocks {
        warnings.push("HFS+: part of the catalog file could not be found".to_string());
    }
    let mut scan = Scan::new();
    let vol_blocks = vol.total_blocks;

    // The live tree.
    let chain = cat.leaf_chain();
    let in_chain: HashSet<u32> = chain.iter().copied().collect();
    let total = u64::from(cat.total_nodes) + vol.journal.map_or(0, |j| j.1 / 512);
    let mut done = 0u64;
    for &n in &chain {
        let Some(node) = cat.node(n) else { continue };
        for (s, e) in records(&node).unwrap_or_default() {
            if let Some(r) = parse_record(&node[s..e], vol_blocks) {
                scan.live(r);
            }
        }
    }
    // Leftovers in the live nodes, and nodes no longer in the tree.
    let mut leftovers = Vec::new();
    for n in 1..cat.total_nodes {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        done += 1;
        if n % 256 == 0 {
            progress(progress_cb, done, total, scan.deleted.len());
        }
        let Some(node) = cat.node(n) else { continue };
        if !is_leaf_node(&node) {
            continue;
        }
        if in_chain.contains(&n) {
            leftovers.extend(
                leftover_records(&node, vol_blocks)
                    .into_iter()
                    .map(|r| (r, Origin::Leftover)),
            );
        } else {
            for (s, e) in records(&node).unwrap_or_default() {
                if let Some(r) = parse_record(&node[s..e], vol_blocks) {
                    leftovers.push((r, Origin::FreeNode));
                }
            }
            leftovers.extend(
                leftover_records(&node, vol_blocks)
                    .into_iter()
                    .map(|r| (r, Origin::FreeNode)),
            );
        }
    }
    // Old copies of catalog nodes in the journal.
    if let Some((off, size)) = vol.journal {
        let size = size.min(MAX_JOURNAL);
        let ns = cat.node_size as u64;
        let chunk = (4 << 20).max(ns * 4);
        let mut pos = 0u64;
        while pos < size && !cancel.load(Ordering::Relaxed) {
            let len = chunk.min(size - pos);
            let Ok(buf) = dev.read_at(vol.base + off + pos, len as usize) else {
                break;
            };
            let mut at = 0usize;
            while at + cat.node_size <= buf.len() {
                let node = &buf[at..at + cat.node_size];
                if is_leaf_node(node) {
                    for (s, e) in records(node).unwrap_or_default() {
                        if let Some(r) = parse_record(&node[s..e], vol_blocks) {
                            leftovers.push((r, Origin::Journal));
                        }
                    }
                    leftovers.extend(
                        leftover_records(node, vol_blocks)
                            .into_iter()
                            .map(|r| (r, Origin::Journal)),
                    );
                }
                at += 512;
            }
            done += len / 512;
            progress(progress_cb, done, total, scan.deleted.len());
            if pos + len >= size {
                break;
            }
            // Overlap, so a node across two reads is seen whole.
            pos += len - ns.min(len);
        }
    }
    for (r, from) in leftovers {
        scan.old(r, from);
    }
    // Hard-link targets.
    if let Some(dir) = scan.private_dir {
        for f in &scan.live_files {
            if f.parent == dir {
                if let Some(n) = f.name.strip_prefix("iNode").and_then(|n| n.parse().ok()) {
                    scan.inodes.insert(n, f.clone());
                }
            }
        }
    }

    let alloc = vol.allocation();
    if alloc.is_none() {
        warnings.push("HFS+: the allocation map could not be read; deleted files are not checked for being overwritten".to_string());
    }
    let in_use = |b: u64| {
        alloc.as_ref().is_some_and(|a| {
            a.get((b / 8) as usize)
                .is_none_or(|v| v & (0x80 >> (b % 8)) != 0)
        })
    };
    let journal_names = [".journal", ".journal_info_block"];
    let mut entries = Vec::new();
    let mut next_id = 1u64;
    let (mut compressed, mut partial) = (0usize, 0usize);
    let mut counts = [0usize; 3];

    let mut push = |scan: &Scan, f: &FileRec, deleted: bool, entries: &mut Vec<RecoveredEntry>| {
        let data = match f.link.and_then(|n| scan.inodes.get(&n)) {
            Some(target) => target,
            None => f,
        };
        if data.compressed {
            compressed += 1;
            return;
        }
        let mut fork = data.fork.clone();
        let mut complete = fork.blocks_in_runs() >= fork.total_blocks;
        if !complete {
            if let Some(t) = &ext_tree {
                fork.runs.extend(t.overflow(data.id, fork.blocks_in_runs()));
                complete = fork.blocks_in_runs() >= fork.total_blocks;
            }
        }
        let size = fork.size;
        let needed = size.div_ceil(vol.block);
        // Runs are counted in units from the device's start: blocks, or
        // sectors for a volume in a wrapper that does not start on a block.
        let unit = if vol.base % vol.block == 0 {
            vol.block
        } else {
            512
        };
        let per = vol.block / unit;
        let mut runs = Vec::new();
        let mut have = 0u64;
        for &(s, c) in &fork.runs {
            if have >= needed {
                break;
            }
            let c = c.min(needed - have);
            runs.push((Some(vol.base / unit + s * per), c * per));
            have += c;
        }
        let health = if size == 0 {
            FileHealth::ZeroByte
        } else if !complete || have < needed {
            partial += 1;
            FileHealth::PartialOrCorrupted
        } else if !deleted {
            FileHealth::Existing
        } else if fork.runs.iter().any(|&(s, c)| (s..s + c).any(&in_use)) {
            FileHealth::Overwritten
        } else {
            FileHealth::Intact
        };
        let folder = scan.folder_path(f.parent);
        let name = clean_name(&f.name);
        let rel_path = if folder.is_empty() {
            name
        } else {
            format!("{folder}/{name}")
        };
        let ext = ext_of(&rel_path);
        let payload = if size == 0 || runs.is_empty() {
            FilePayload::Empty
        } else {
            FilePayload::Extents {
                runs,
                unit_bytes: unit,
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
            modified_unix: if f.mtime == 0 {
                0
            } else {
                i64::from(f.mtime) - HFS_EPOCH
            },
            fs_kind: FileSystemKind::HfsPlus,
            health,
            source: EntrySource::Hfs(f.id),
            payload,
        });
        next_id += 1;
    };

    if include_existing {
        for f in &scan.live_files {
            let hidden = (f.parent == ROOT_FOLDER && journal_names.contains(&f.name.as_str()))
                || Some(f.parent) == scan.private_dir;
            if !hidden {
                push(&scan, f, false, &mut entries);
            }
        }
    }
    let mut deleted: Vec<&Found> = scan.deleted.values().collect();
    deleted.sort_by_key(|d| d.rec.id);
    for d in deleted {
        counts[d.from as usize] += 1;
        push(&scan, &d.rec, true, &mut entries);
    }

    let [leftover, free_node, journal] = counts;
    if journal > 0 {
        warnings.push(format!(
            "HFS+ journal: {journal} deleted files found in older copies of the catalog"
        ));
    }
    if leftover + free_node > 0 {
        warnings.push(format!(
            "HFS+ catalog: {} deleted files found in its free space",
            leftover + free_node
        ));
    }
    if compressed > 0 {
        warnings.push(format!(
            "HFS+: {compressed} files compressed by macOS were skipped"
        ));
    }
    if partial > 0 {
        warnings.push(format!(
            "HFS+: {partial} files are listed in part: the rest of their blocks is not recorded"
        ));
    }
    if scan.deleted.is_empty() {
        warnings.push("No deleted HFS+ entries found; try Deep Carving.".to_string());
    }
    Ok((entries, warnings))
}

/// Block size and the in-use map of an HFS+ volume (bit `n` = block `n`, from
/// the start of the volume, least significant bit first). `None` for a volume
/// inside an HFS wrapper, whose blocks don't start at the device's start.
pub fn volume_allocation(dev: &dyn BlockDevice) -> Option<(u64, Vec<u8>)> {
    let vol = Vol::open(dev).ok()?;
    if vol.base != 0 {
        return None;
    }
    let raw = vol.allocation()?;
    // HFS+ numbers bits from the top of each byte.
    Some((vol.block, raw.iter().map(|b| b.reverse_bits()).collect()))
}

#[cfg(test)]
mod tests;
