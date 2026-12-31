//! ReFS 3.x: lists a volume and finds deleted files in the old copies of its
//! folder pages.
//!
//! ReFS never changes a metadata page in place: it writes a new copy and frees
//! the old one, so the folder as it was before a deletion stays on the disk
//! until the space is used again. A deleted file is one an old folder page
//! lists and the current folder does not.
//!
//! Layout (all integers little-endian):
//! - Boot sector: `ReFS`, sector and cluster size, version, container size.
//! - Superblock (`SUPB`, cluster 30, copies at the end) → two checkpoints
//!   (`CHKP`) → the roots of the volume's B+ trees. The newest checkpoint
//!   counts.
//! - Every tree page (`MSB+`, 16 KiB or one 64 KiB cluster) names the table it
//!   belongs to; a folder's table is its object id.
//! - Block numbers are virtual: `number >> (log2(clusters per container) + 1)`
//!   picks a row of the container table (which itself uses plain numbers).
//! - A folder entry holds a file's times and size and a small tree of its
//!   attributes: small files sit inside it, larger ones are lists of runs.
//!
//! Format notes: Joachim Metz's libfsrefs documentation, checked against a
//! ReFS 3.14 volume written by Windows.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::ntfs::filetime_to_unix;
use crate::core::ntfs::old_records::starts_like;
use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

/// The object id of the root folder.
const ROOT: u64 = 0x600;
/// Where the superblock sits, in clusters.
const SUPERBLOCK: u64 = 30;
const PAGE_HEADER: usize = 80;
/// The deepest tree or folder chain followed.
const MAX_DEPTH: usize = 64;
const CHUNK: u64 = 1 << 20;
/// What is read of each container to tell whether it holds metadata.
const PROBE: u64 = 128 << 10;

/// Whether `boot` is the boot sector of a ReFS volume.
pub fn is_refs_boot(boot: &[u8]) -> bool {
    boot.len() >= 72 && &boot[3..11] == b"ReFS\0\0\0\0" && &boot[16..20] == b"FSRS"
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
/// The four block numbers of a reference to a page.
fn block_ref(b: &[u8], o: usize) -> Option<[u64; 4]> {
    Some([
        u64_at(b, o)?,
        u64_at(b, o + 8)?,
        u64_at(b, o + 16)?,
        u64_at(b, o + 24)?,
    ])
}

/// A tree node: where its header is, and its flags.
struct Node {
    header: usize,
    branch: bool,
    /// Byte offset of each record.
    records: Vec<usize>,
}

/// The node whose "offset of the node header" field is at `buf[base]`.
fn node(buf: &[u8], base: usize) -> Option<Node> {
    let header = base.checked_add(u32_at(buf, base)? as usize)?;
    let flags = *buf.get(header.checked_add(13)?)?;
    let table = header.checked_add(u32_at(buf, header + 16)? as usize)?;
    let count = u32_at(buf, header + 20)? as usize;
    if count > buf.len() / 4 {
        return None;
    }
    let records = (0..count)
        .map(|i| Some(header + (u32_at(buf, table + 4 * i)? & 0xFFFF) as usize))
        .collect::<Option<_>>()?;
    Some(Node {
        header,
        branch: flags & 1 != 0,
        records,
    })
}

/// (key, value) of the record at `at`.
fn key_value(buf: &[u8], at: usize) -> Option<(&[u8], &[u8])> {
    let field = |o| u16_at(buf, at + o).map(usize::from);
    let (key, key_len) = (at + field(4)?, field(6)?);
    let (value, value_len) = (at + field(10)?, field(12)?);
    Some((
        buf.get(key..key + key_len)?,
        buf.get(value..value + value_len)?,
    ))
}

fn records_of<'a>(buf: &'a [u8], n: &Node) -> impl Iterator<Item = (&'a [u8], &'a [u8])> + 'a {
    let at = n.records.clone();
    at.into_iter().filter_map(move |r| key_value(buf, r))
}

struct Volume<'a> {
    dev: &'a dyn BlockDevice,
    cluster: u64,
    clusters: u64,
    /// Clusters per container.
    per_container: u64,
    /// Container id → its first cluster.
    containers: HashMap<u64, u64>,
    /// Bytes of a tree page.
    page: usize,
}

impl Volume<'_> {
    fn physical(&self, block: u64) -> Option<u64> {
        let shift = self.per_container.trailing_zeros() + 1;
        let start = self.containers.get(&(block >> shift))?;
        let at = start.checked_add(block & (self.per_container - 1))?;
        (at < self.clusters).then_some(at)
    }

    /// The page at `blocks`, and the clusters it takes. `virtual_blocks` is
    /// false for the superblock, checkpoints and the container table.
    fn page(&self, blocks: [u64; 4], virtual_blocks: bool) -> Option<(Vec<u8>, Vec<u64>)> {
        let count = (self.page as u64 / self.cluster).max(1) as usize;
        let mut buf = Vec::with_capacity(self.page);
        let mut at = Vec::with_capacity(count);
        for &b in blocks.iter().take(count) {
            let c = if virtual_blocks {
                self.physical(b)?
            } else {
                (b < self.clusters).then_some(b)?
            };
            let part = self
                .dev
                .read_at(c * self.cluster, self.cluster as usize)
                .ok()?;
            if part.len() < self.cluster as usize {
                return None;
            }
            buf.extend_from_slice(&part);
            at.push(c);
        }
        Some((buf, at))
    }

    /// A page at consecutive clusters from `first`.
    fn page_from(&self, first: u64, signature: &[u8]) -> Option<Vec<u8>> {
        let blocks = [0, 1, 2, 3].map(|i| first.saturating_add(i));
        let (buf, _) = self.page(blocks, false)?;
        buf.starts_with(signature).then_some(buf)
    }

    /// Calls `each` with every leaf record of the tree at `blocks`. Collects
    /// the clusters of its pages in `used`. False when a page couldn't be read.
    fn walk(
        &self,
        blocks: [u64; 4],
        virtual_blocks: bool,
        depth: usize,
        used: &mut HashSet<u64>,
        each: &mut dyn FnMut(&[u8], &[u8]),
    ) -> bool {
        let Some((buf, at)) = self.page(blocks, virtual_blocks) else {
            return false;
        };
        // A page seen twice is a loop.
        if !buf.starts_with(b"MSB+") || depth > 12 || !used.insert(at[0]) {
            return false;
        }
        used.extend(at);
        let Some(n) = node(&buf, PAGE_HEADER) else {
            return false;
        };
        let mut whole = true;
        for (key, value) in records_of(&buf, &n) {
            if n.branch {
                whole &= block_ref(value, 0)
                    .is_some_and(|b| self.walk(b, virtual_blocks, depth + 1, used, each));
            } else {
                each(key, value);
            }
        }
        whole
    }
}

/// The volume and the roots of its trees.
fn open(dev: &dyn BlockDevice) -> io::Result<(Volume<'_>, Vec<[u64; 4]>)> {
    let bad = |m: String| io::Error::new(io::ErrorKind::InvalidData, m);
    let boot = dev.read_at(0, 512)?;
    if !is_refs_boot(&boot) {
        return Err(bad("not a ReFS volume".into()));
    }
    let field = |o| u64_at(&boot, o).unwrap_or(0);
    let bytes_per_sector = u64::from(u32_at(&boot, 32).unwrap_or(0));
    let cluster = bytes_per_sector * u64::from(u32_at(&boot, 36).unwrap_or(0));
    let (major, minor) = (boot[40], boot[41]);
    let container = field(64);
    if major != 3
        || !matches!(cluster, 4096 | 65536)
        || !container.is_multiple_of(cluster.max(1))
        || !(container / cluster.max(1)).is_power_of_two()
    {
        return Err(bad(format!(
            "ReFS {major}.{minor} is not supported (3.4 and later are); try Deep Scan"
        )));
    }
    let clusters = (field(24).saturating_mul(bytes_per_sector)).min(dev.total_size()) / cluster;
    let mut vol = Volume {
        dev,
        cluster,
        clusters,
        per_container: container / cluster,
        containers: HashMap::new(),
        page: cluster.max(16384) as usize,
    };

    let superblock = [
        SUPERBLOCK,
        clusters.saturating_sub(3),
        clusters.saturating_sub(2),
    ]
    .into_iter()
    .find_map(|c| vol.page_from(c, b"SUPB"))
    .ok_or_else(|| bad("ReFS superblock not found".into()))?;
    let list = u32_at(&superblock, PAGE_HEADER + 32).unwrap_or(0) as usize;
    let count = u32_at(&superblock, PAGE_HEADER + 36).unwrap_or(0).min(4) as usize;
    let mut checkpoints: Vec<Vec<u8>> = (0..count)
        .filter_map(|i| u64_at(&superblock, list + 8 * i))
        .filter_map(|c| vol.page_from(c, b"CHKP"))
        .collect();
    checkpoints.sort_by_key(|c| std::cmp::Reverse(u64_at(c, PAGE_HEADER + 16)));

    for chk in &checkpoints {
        let count = u32_at(chk, 0x90).unwrap_or(0) as usize;
        let after = u32_at(chk, 0x94).unwrap_or(0) as usize;
        if !(8..=32).contains(&count) {
            continue;
        }
        // 3.14 points at the list of references; older versions keep it here.
        for list in [after, 0x94] {
            let roots: Option<Vec<[u64; 4]>> = (0..count)
                .map(|i| block_ref(chk, u32_at(chk, list + 4 * i)? as usize))
                .collect();
            let Some(roots) = roots else { continue };
            // Tree 7 is the container table, tree 8 its copy.
            for table in roots.iter().skip(7).take(2) {
                let mut rows = HashMap::new();
                let per_container = vol.per_container;
                vol.walk(*table, false, 0, &mut HashSet::new(), &mut |_, v| {
                    // A row ends with the container's first cluster and its
                    // length; rows are longer with 64 KiB clusters.
                    let tail = v.len().checked_sub(16);
                    let start = tail.and_then(|at| u64_at(v, at));
                    let len = tail.and_then(|at| u64_at(v, at + 8));
                    if let (Some(id), Some(start), true) =
                        (u64_at(v, 0), start, len == Some(per_container))
                    {
                        rows.insert(id, start);
                    }
                });
                if !rows.is_empty() {
                    vol.containers = rows;
                    return Ok((vol, roots));
                }
            }
        }
    }
    Err(bad(
        "ReFS checkpoint or container table is damaged; try Deep Scan".into(),
    ))
}

#[derive(Clone, PartialEq)]
enum Data {
    Resident(Vec<u8>),
    /// `(first cluster or sparse, clusters)`, in file order.
    Runs(Vec<(Option<u64>, u64)>),
    Unreadable,
}

#[derive(Clone)]
struct FileRec {
    created: u64,
    modified: u64,
    size: u64,
    data: Data,
}

/// The runs of the data node at `a[base]`, as `(file cluster, block, count)`.
fn run_list(
    vol: &Volume,
    a: &[u8],
    base: usize,
    seen: &mut Vec<u64>,
    out: &mut Vec<(u64, u64, u64)>,
) -> bool {
    let Some(n) = node(a, base) else { return false };
    let mut whole = true;
    for &at in &n.records {
        if n.branch {
            let page = key_value(a, at)
                .and_then(|(_, v)| block_ref(v, 0))
                .and_then(|b| vol.page(b, true));
            whole &= match page {
                // A page seen twice is a loop, and would multiply with each level.
                Some((p, at)) if !seen.contains(&at[0]) && seen.len() < 4096 => {
                    seen.push(at[0]);
                    run_list(vol, &p, PAGE_HEADER, seen, out)
                }
                _ => false,
            };
        } else {
            match (u64_at(a, at), u64_at(a, at + 12), u32_at(a, at + 20)) {
                (Some(block), Some(vcn), Some(count)) if count > 0 => {
                    out.push((vcn, block, u64::from(count)))
                }
                _ => whole = false,
            }
        }
        if out.len() > 1 << 20 {
            return false;
        }
    }
    whole && n.header < a.len()
}

/// Runs of clusters on the disk covering `size` bytes, gaps as sparse: also one
/// at the end, as `list` is all there is.
fn disk_runs(vol: &Volume, mut list: Vec<(u64, u64, u64)>, size: u64) -> Option<Data> {
    list.sort_unstable();
    let needed = size.div_ceil(vol.cluster);
    let mut runs: Vec<(Option<u64>, u64)> = Vec::new();
    let mut next = 0u64;
    for (vcn, block, count) in list {
        if next >= needed || vcn.saturating_add(count) <= next {
            continue;
        }
        if vcn < next {
            return None; // two answers for the same part of the file
        }
        if vcn > next {
            runs.push((None, vcn.min(needed) - next));
            next = vcn.min(needed);
        }
        // A run stays inside its container.
        if (block & (vol.per_container - 1)) + count > vol.per_container {
            return None;
        }
        let first = vol.physical(block)?;
        let count = count.min(needed - next);
        if first + count > vol.clusters {
            return None;
        }
        match runs.last_mut() {
            Some((Some(start), len)) if *start + *len == first => *len += count,
            _ if count > 0 => runs.push((Some(first), count)),
            _ => {}
        }
        next += count;
    }
    if next < needed {
        runs.push((None, needed - next));
    }
    Some(Data::Runs(runs))
}

/// The file described by a folder entry's value.
fn file_record(vol: &Volume, value: &[u8]) -> Option<FileRec> {
    // Times and size sit between the two offsets at the front.
    if u32_at(value, 0)? < 96 {
        return None;
    }
    let mut file = FileRec {
        created: u64_at(value, 40)?,
        modified: u64_at(value, 48)?,
        size: u64_at(value, 88)?,
        data: Data::Unreadable,
    };
    let n = node(value, 0)?;
    for (key, a) in records_of(value, &n) {
        // Attribute type 0x80 is the unnamed data stream.
        if u16_at(key, 12) != Some(0x80) {
            continue;
        }
        match u32_at(key, 8) {
            Some(0x8000_0001) => {
                let start = u32_at(a, 8)? as usize + u32_at(a, 12)? as usize;
                let size = u64_at(a, 32)?;
                let end = start.checked_add(usize::try_from(size).ok()?)?;
                file.size = size;
                file.data = Data::Resident(a.get(start..end)?.to_vec());
                break;
            }
            Some(0x8000_0002) => {
                let mut list = Vec::new();
                // The entry also holds small records of this type that are
                // no run list.
                if !run_list(vol, a, 0, &mut Vec::new(), &mut list) || list.is_empty() {
                    continue;
                }
                file.size = u64_at(a, 56)?;
                if let Some(data) = disk_runs(vol, list, file.size) {
                    file.data = data;
                }
                break;
            }
            _ => {}
        }
    }
    // A file with no data attribute is empty.
    if file.size == 0 {
        file.data = Data::Resident(Vec::new());
    }
    Some(file)
}

enum Entry {
    Folder(u64),
    File(FileRec),
}

/// The name and meaning of one record of a folder table.
fn folder_entry(vol: &Volume, key: &[u8], value: &[u8]) -> Option<(String, Entry)> {
    if u16_at(key, 0)? != 0x30 {
        return None;
    }
    let units: Vec<u16> = key
        .get(4..)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_le_bytes(*p))
        .collect();
    let name: String = char::decode_utf16(units)
        .map(|c| c.unwrap_or('_'))
        .map(|c| {
            if c < ' ' || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let entry = match u16_at(key, 2)? {
        1 => Entry::File(file_record(vol, value)?),
        2 => Entry::Folder(u64_at(value, 8).filter(|&id| id > ROOT)?),
        _ => return None,
    };
    Some((name, entry))
}

/// The folders and files of the current file system.
#[derive(Default)]
struct Live {
    /// Folder id → (parent id, name).
    folders: HashMap<u64, (u64, String)>,
    files: BTreeMap<(u64, String), FileRec>,
    /// Clusters taken by current files and folder pages.
    pages: HashSet<u64>,
    data: BTreeMap<u64, u64>,
}

impl Live {
    /// Files can share clusters: joins the runs in `data`, so that a short one
    /// doesn't hide a long one that starts before it.
    fn join_runs(&mut self) {
        let mut joined: BTreeMap<u64, u64> = BTreeMap::new();
        for (&start, &n) in &self.data {
            match joined.last_entry() {
                Some(mut e) if *e.key() + *e.get() >= start => {
                    let len = (start + n - *e.key()).max(*e.get());
                    e.insert(len);
                }
                _ => {
                    joined.insert(start, n);
                }
            }
        }
        self.data = joined;
    }

    fn uses(&self, first: u64, count: u64) -> bool {
        let data = self
            .data
            .range(..first + count)
            .next_back()
            .is_some_and(|(&s, &n)| s + n > first);
        data || (first..first + count.min(1 << 16)).any(|c| self.pages.contains(&c))
    }
}

fn read_live(vol: &Volume, objects: &HashMap<u64, [u64; 4]>, cancel: &AtomicBool) -> (Live, u32) {
    let mut live = Live::default();
    let mut unread = 0;
    let mut queue = vec![ROOT];
    let mut seen = HashSet::from([ROOT]);
    while let Some(folder) = queue.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(&root) = objects.get(&folder) else {
            unread += 1;
            continue;
        };
        let mut pages = HashSet::new();
        let mut entries = Vec::new();
        let whole = vol.walk(root, true, 0, &mut pages, &mut |k, v| {
            entries.extend(folder_entry(vol, k, v));
        });
        unread += u32::from(!whole);
        live.pages.extend(pages);
        for (name, entry) in entries {
            match entry {
                Entry::Folder(id) => {
                    if seen.insert(id) {
                        live.folders.insert(id, (folder, name));
                        queue.push(id);
                    }
                }
                Entry::File(file) => {
                    if let Data::Runs(runs) = &file.data {
                        for &(start, n) in runs {
                            if let Some(start) = start {
                                let len = live.data.entry(start).or_default();
                                *len = n.max(*len);
                            }
                        }
                    }
                    live.files.insert((folder, name), file);
                }
            }
        }
    }
    live.join_runs();
    (live, unread)
}

/// What the old folder pages say.
#[derive(Default)]
struct Old {
    /// Folder id → its parent and name on the newest page, and that page's clock.
    folders: HashMap<u64, (u64, (u64, String))>,
    /// (folder, name, creation time) → the newest copy and its page's clock.
    files: BTreeMap<(u64, String, u64), (u64, FileRec)>,
}

impl Old {
    /// Takes the entries of a folder page that is not part of the current file
    /// system.
    fn feed(&mut self, vol: &Volume, live: &Live, page: &[u8]) {
        let (Some(clock), Some(folder)) = (u64_at(page, 24), u64_at(page, 72)) else {
            return;
        };
        if folder < ROOT || u64_at(page, 64) != Some(0) {
            return;
        }
        let Some(n) = node(page, PAGE_HEADER).filter(|n| !n.branch) else {
            return;
        };
        for (key, value) in records_of(page, &n) {
            match folder_entry(vol, key, value) {
                Some((name, Entry::Folder(id))) => {
                    if self.folders.get(&id).is_none_or(|(c, _)| *c < clock) {
                        self.folders.insert(id, (clock, (folder, name)));
                    }
                }
                Some((name, Entry::File(file))) => {
                    // The same file as now, only saved again.
                    let at = (folder, name);
                    if live
                        .files
                        .get(&at)
                        .is_some_and(|f| f.created == file.created)
                    {
                        continue;
                    }
                    let key = (at.0, at.1, file.created);
                    if self.files.get(&key).is_none_or(|(c, _)| *c < clock) {
                        self.files.insert(key, (clock, file));
                    }
                }
                None => {}
            }
        }
    }
}

/// Reads `start..end` (in clusters) and hands every old folder page to `old`.
fn search(
    vol: &Volume,
    live: &Live,
    old: &mut Old,
    (start, end): (u64, u64),
    cancel: &AtomicBool,
    done: &mut dyn FnMut(u64, usize),
) {
    let step = vol.cluster as usize;
    let per_chunk = (CHUNK / vol.cluster).max(1);
    let mut at = start;
    while at < end && !cancel.load(Ordering::Relaxed) {
        let n = per_chunk.min(end - at);
        let buf = vol
            .dev
            .read_at(at * vol.cluster, (n * vol.cluster) as usize)
            .unwrap_or_default();
        for i in 0..buf.len() / step {
            let cluster = at + i as u64;
            if !buf[i * step..].starts_with(b"MSB+") || live.pages.contains(&cluster) {
                continue;
            }
            // Old pages keep their blocks together.
            let first = [cluster, cluster + 1, cluster + 2, cluster + 3];
            if let Some((page, _)) = vol.page(first, false) {
                old.feed(vol, live, &page);
            }
        }
        at += n;
        done(n, old.files.len());
    }
}

/// The containers the quick scan reads: those holding current pages, and
/// those that start with a tree page. Old folder pages often sit in areas no
/// current page is in; metadata fills an area from its start.
fn metadata_areas<'a>(
    vol: &Volume,
    current: impl Iterator<Item = &'a u64>,
    cancel: &AtomicBool,
) -> Vec<(u64, u64)> {
    let mut starts: HashSet<u64> = current.map(|c| c - c % vol.per_container).collect();
    let probe = (PROBE / vol.cluster).max(1).min(vol.per_container);
    let mut at = 0;
    while at < vol.clusters && !cancel.load(Ordering::Relaxed) {
        if !starts.contains(&at) {
            let buf = vol
                .dev
                .read_at(at * vol.cluster, (probe * vol.cluster) as usize)
                .unwrap_or_default();
            if buf
                .chunks(vol.cluster as usize)
                .any(|c| c.starts_with(b"MSB+"))
            {
                starts.insert(at);
            }
        }
        at += vol.per_container;
    }
    let mut starts: Vec<u64> = starts.into_iter().collect();
    starts.sort_unstable();
    starts
        .into_iter()
        .map(|s| (s, (s + vol.per_container).min(vol.clusters)))
        .collect()
}

fn folder_path(mut id: u64, live: &Live, old: &Old) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    while id != ROOT && parts.len() < MAX_DEPTH {
        let old = || old.folders.get(&id).map(|(_, f)| f);
        match live.folders.get(&id).or_else(old) {
            // Folders inside each other, from pages of different times.
            _ if !seen.insert(id) => break,
            Some((parent, name)) => {
                parts.push(name.clone());
                id = *parent;
            }
            None => {
                parts.push(format!("Folder_{id:X}"));
                break;
            }
        }
    }
    parts.reverse();
    parts.join("/")
}

fn entry_for(
    vol: &Volume,
    live: &Live,
    path: String,
    folder: u64,
    file: &FileRec,
    deleted: bool,
) -> RecoveredEntry {
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let (health, payload) = match &file.data {
        _ if file.size == 0 => (FileHealth::ZeroByte, FilePayload::Empty),
        Data::Unreadable => (FileHealth::PartialOrCorrupted, FilePayload::Empty),
        Data::Resident(bytes) => (
            if deleted {
                FileHealth::Resident
            } else {
                FileHealth::Existing
            },
            FilePayload::Inline(bytes.clone()),
        ),
        Data::Runs(runs) => {
            let reused = deleted
                && runs
                    .iter()
                    .any(|&(s, n)| s.is_some_and(|s| live.uses(s, n)));
            let head = runs
                .first()
                .and_then(|&(s, _)| s)
                .and_then(|s| {
                    let len = file.size.min(4096) as usize;
                    vol.dev.read_at(s * vol.cluster, len).ok()
                })
                .unwrap_or_default();
            let health = if !deleted {
                FileHealth::Existing
            } else if reused {
                FileHealth::Overwritten
            } else if !head.is_empty() && head.iter().all(|&b| b == 0) {
                FileHealth::LikelyTrimmedZero
            } else if starts_like(&ext, &head) == Some(false) {
                FileHealth::PartialOrCorrupted
            } else {
                FileHealth::Intact
            };
            (
                health,
                FilePayload::Extents {
                    runs: runs.clone(),
                    unit_bytes: vol.cluster,
                    file_size: file.size,
                    compressed: false,
                    compression_unit_bytes: 0,
                },
            )
        }
    };
    RecoveredEntry {
        id: 0,
        rel_path: path,
        category: FileCategory::from_ext(&ext),
        ext,
        size: file.size,
        modified_unix: filetime_to_unix(file.modified),
        fs_kind: FileSystemKind::ReFs,
        health,
        source: EntrySource::Refs(folder),
        payload,
    }
}

/// Lists the deleted files of a ReFS volume (and the current ones when asked).
///
/// Old folder pages are looked for in the volume's metadata areas; with
/// `whole_volume` everywhere, which takes as long as reading the drive.
pub fn scan_refs(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    whole_volume: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let (vol, roots) = open(dev.as_ref())?;
    let mut warnings = Vec::new();

    let mut objects = HashMap::new();
    let mut table_pages = HashSet::new();
    // Tree 0 is the object table, tree 5 its copy.
    for root in [roots.first(), roots.get(5)].into_iter().flatten() {
        vol.walk(*root, true, 0, &mut table_pages, &mut |k, v| {
            if let (Some(id), Some(r)) = (u64_at(k, 8), block_ref(v, 32)) {
                objects.entry(id).or_insert(r);
            }
        });
    }
    let (live, unread) = read_live(&vol, &objects, cancel);
    if unread > 0 {
        warnings.push(format!(
            "ReFS: {unread} folders could not be read completely"
        ));
    }

    let areas: Vec<(u64, u64)> = if whole_volume {
        vec![(0, vol.clusters)]
    } else {
        metadata_areas(&vol, live.pages.iter().chain(&table_pages), cancel)
    };
    let total: u64 = areas.iter().map(|(s, e)| e - s).sum();
    let mut old = Old::default();
    let mut read = 0u64;
    let mut reported = 0u64;
    for area in areas {
        search(&vol, &live, &mut old, area, cancel, &mut |n, found| {
            read += n;
            if (read - reported) * vol.cluster >= 64 << 20 || read >= total {
                reported = read;
                progress_cb(ScanEvent::Progress {
                    stage: "ReFS".to_string(),
                    fraction: read as f32 / total.max(1) as f32,
                    found_count: found,
                    detail: format!(
                        "{}/{} MB",
                        (read * vol.cluster) >> 20,
                        (total * vol.cluster) >> 20
                    ),
                });
            }
        });
    }

    // A renamed or moved file is still there under its new name.
    let current: HashSet<(u64, u64)> = live
        .files
        .values()
        .filter_map(|f| match &f.data {
            Data::Runs(r) => Some((r.first()?.0?, f.size)),
            _ => None,
        })
        .collect();
    let renamed = |f: &FileRec| match &f.data {
        Data::Runs(r) => r
            .first()
            .and_then(|r| r.0)
            .is_some_and(|s| current.contains(&(s, f.size))),
        Data::Resident(_) => live
            .files
            .values()
            .any(|l| l.created == f.created && l.modified == f.modified && l.data == f.data),
        Data::Unreadable => false,
    };

    let mut entries = Vec::new();
    let join = |folder: String, name: &str| {
        if folder.is_empty() {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        }
    };
    for ((folder, name, _), (_, file)) in &old.files {
        if renamed(file) {
            continue;
        }
        let path = join(folder_path(*folder, &live, &old), name);
        entries.push(entry_for(&vol, &live, path, *folder, file, true));
    }
    if include_existing {
        for ((folder, name), file) in &live.files {
            let path = join(folder_path(*folder, &live, &old), name);
            entries.push(entry_for(&vol, &live, path, *folder, file, false));
        }
    }
    for (i, e) in entries.iter_mut().enumerate() {
        e.id = i as u64;
    }
    if !whole_volume {
        warnings.push(
            "ReFS: deleted files were searched for in the drive's metadata areas. \
             For a deeper search tick \"Also find files from before a format\"."
                .to_string(),
        );
    }
    Ok((entries, warnings))
}

#[cfg(test)]
#[path = "refs/tests.rs"]
mod tests;
