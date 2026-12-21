//! Files from before a format on FAT32 and exFAT volumes.
//!
//! A quick format writes a new boot sector, an empty FAT (and on exFAT a new
//! allocation bitmap) and a new, empty root folder. Every other folder of the
//! old file system is still where it was, with the names, sizes, dates and
//! first clusters of its files. This pass reads the whole volume once (through
//! the old-records pass of [`crate::core::ntfs::old_records`]) and collects:
//!
//! - FAT folders, found by the `.` and `..` entries every sub-folder starts
//!   with. They name their own cluster and their parent's, which also gives
//!   the old volume's cluster size and data start.
//! - Other sectors that hold FAT folder entries: the later clusters of a
//!   folder that grew after files were written behind it.
//! - exFAT entry sets (file, stream extension and name entries), which carry a
//!   checksum. A folder's set says where its own entries start.
//!
//! The old FAT is gone, so a folder's later clusters are matched to it by
//! position: each one goes to the unfinished folder that ends closest before
//! it, as files are mostly written forwards. Each file is read as one run of
//! clusters from its first one, the way most files on a card or stick are
//! stored; files whose start doesn't look like their type are marked as
//! possibly damaged.
//!
//! Names of the folders that sat in the old root are lost with it: those come
//! back as `Folder_<cluster>`.

use super::*;
use std::collections::{BTreeMap, HashMap};

use crate::core::freespace::AllocMap;
use crate::core::ntfs::old_records::{starts_like, FOLDER};

/// Entry ids of this pass start here, clear of the NTFS old-records pass.
const FIRST_ID: u64 = 2_500_000_000;
/// The most clusters read for one folder.
const MAX_DIR_CLUSTERS: u64 = 512;
/// The most folders that vote on an exFAT volume's layout.
const VOTERS: usize = 64;
const VOTE_SPOTS: usize = 4096;
/// The most sectors of loose FAT folder entries kept.
const MAX_LOOSE: usize = 1 << 20;

/// A FAT folder found by its `.` and `..` entries.
struct FatDir {
    offset: u64,
    cluster: u32,
    parent: u32,
}

/// One exFAT entry set (a file or a folder).
struct ExSet {
    offset: u64,
    name: String,
    is_dir: bool,
    first: u32,
    len: u64,
    contiguous: bool,
    modified: i64,
}

/// Gathers old folders from the chunks of a whole-volume read; see the module
/// documentation.
pub struct Collector {
    /// Folder clusters of the current file system, sorted: the normal scan
    /// lists what is in them.
    current: Vec<(u64, u64)>,
    fat_dirs: Vec<FatDir>,
    /// Sectors that hold FAT folder entries.
    fat_sectors: Vec<u64>,
    ex_sets: Vec<ExSet>,
    machine_offset: i64,
}

impl Collector {
    pub fn new(dev: &Arc<dyn BlockDevice>, kind: FileSystemKind) -> Self {
        let mut current = tree_dir_ranges(dev, kind);
        current.sort_unstable();
        Self {
            current,
            fat_dirs: Vec::new(),
            fat_sectors: Vec::new(),
            ex_sets: Vec::new(),
            machine_offset: crate::core::types::local_utc_offset_secs(),
        }
    }

    /// Looks at the first `len` bytes of `buf`, read at byte `off`. Bytes past
    /// `len` are only used to finish an entry set that starts before it.
    pub fn feed(&mut self, off: u64, buf: &[u8], len: usize) {
        let mut at = 0usize;
        while at + 64 <= buf.len() && at < len {
            let pos = off + at as u64;
            let slot = &buf[at..];
            if pos.is_multiple_of(512) && slot.len() >= 512 {
                if let Some((cluster, parent)) = dot_entries(slot) {
                    self.fat_dirs.push(FatDir {
                        offset: pos,
                        cluster,
                        parent,
                    });
                } else if self.fat_sectors.len() < MAX_LOOSE && fat_entries_here(&slot[..512]) {
                    self.fat_sectors.push(pos);
                }
            }
            if slot[0] & 0x7F == 0x05 {
                if let Some(set) = exfat_set(slot, pos, self.machine_offset) {
                    self.ex_sets.push(set);
                }
            }
            at += 32;
        }
    }

    /// The files of the folders found, under [`FOLDER`].
    pub fn finish(
        self,
        dev: &Arc<dyn BlockDevice>,
        kind: FileSystemKind,
        cancel: &AtomicBool,
    ) -> (Vec<RecoveredEntry>, Vec<String>) {
        let in_current = |off: u64| {
            let i = self.current.partition_point(|r| r.0 <= off);
            i > 0 && off < self.current[i - 1].1
        };
        let alloc = AllocMap::build(dev, kind);
        let live = |off: u64| alloc.as_ref().is_some_and(|m| m.is_used(off));
        let old = |off: u64| !in_current(off) && !live(off);
        let geometry = current_geometry(dev.as_ref(), kind);

        let fat_dirs: Vec<FatDir> = self
            .fat_dirs
            .into_iter()
            .filter(|d| old(d.offset))
            .collect();
        let fat_sectors: Vec<u64> = self.fat_sectors.into_iter().filter(|&s| old(s)).collect();
        // An exFAT format leaves the unused part of its FAT as it was, so an old
        // folder can still sit in front of the new data area, which counts as
        // in use. Entry sets are checksummed: nothing there passes by chance.
        let before_data = |off: u64| geometry.is_some_and(|(_, data)| off < data);
        let ex_sets: Vec<ExSet> = self
            .ex_sets
            .into_iter()
            .filter(|s| old(s.offset) || before_data(s.offset))
            .collect();

        let mut out = Out {
            dev: dev.as_ref(),
            total: dev.total_size(),
            live: &live,
            entries: Vec::new(),
        };
        fat_files(
            &mut out,
            fat_dirs,
            &fat_sectors,
            geometry,
            self.machine_offset,
            cancel,
        );
        exfat_files(&mut out, ex_sets, geometry, cancel);

        let mut entries = out.entries;
        for (i, e) in entries.iter_mut().enumerate() {
            e.id = FIRST_ID + i as u64;
        }
        let mut warnings = Vec::new();
        if !entries.is_empty() {
            warnings.push(format!(
                "Old file records: {} files from before a format are listed under {FOLDER}",
                entries.len()
            ));
        }
        (entries, warnings)
    }
}

/// The current volume's cluster size and the byte offset of its cluster 2,
/// when it is FAT32 or exFAT.
fn current_geometry(dev: &dyn BlockDevice, kind: FileSystemKind) -> Option<(u64, u64)> {
    let map = match kind {
        FileSystemKind::ExFat => exfat_allocation(dev),
        FileSystemKind::Fat32 => fat32_allocation(dev),
        _ => None,
    }?;
    Some((map.cluster_size, map.data_offset))
}

/// The own and parent cluster of a FAT sub-folder starting at `slot`.
fn dot_entries(slot: &[u8]) -> Option<(u32, u32)> {
    let dot = &slot[..32];
    let dotdot = &slot[32..64];
    if &dot[..11] != b".          " || &dotdot[..11] != b"..         " {
        return None;
    }
    if dot[11] & 0x10 == 0 || dotdot[11] & 0x10 == 0 || dot[11] & 0xC0 != 0 {
        return None;
    }
    let own = first_cluster(dot);
    (own >= 2).then_some((own, first_cluster(dotdot)))
}

fn first_cluster(e: &[u8]) -> u32 {
    (u32::from(u16::from_le_bytes([e[20], e[21]])) << 16)
        | u32::from(u16::from_le_bytes([e[26], e[27]]))
}

/// Whether `bytes` hold FAT folder entries: every entry up to the end marker
/// looks like a long-name piece or an 8.3 entry, with at least one 8.3 entry,
/// and none is the `.` entry that starts a folder.
pub(crate) fn fat_entries_here(bytes: &[u8]) -> bool {
    let mut short = 0;
    for e in bytes.as_chunks::<32>().0 {
        if e[0] == 0x00 {
            break;
        }
        if e[11] == 0x0F {
            let seq = e[0] & 0x1F;
            if e[12] != 0 || e[26] != 0 || e[27] != 0 || (e[0] != 0xE5 && !(1..=20).contains(&seq))
            {
                return false;
            }
            continue;
        }
        let name_ok = (e[0] >= 0x20 || e[0] == 0x05)
            && e[0] != b'.'
            && e[1..11]
                .iter()
                .all(|&b| b >= 0x20 && !b"\"*+,/:;<=>?[\\]|".contains(&b));
        if e[11] & 0xC0 != 0 || e[12] & !0x18 != 0 || !name_ok {
            return false;
        }
        short += 1;
    }
    short > 0
}

/// The exFAT entry set starting at `slot` (in use or deleted), when its parts
/// fit together and its checksum matches.
fn exfat_set(slot: &[u8], offset: u64, machine_offset: i64) -> Option<ExSet> {
    let in_use = slot[0] & 0x80;
    let secondaries = usize::from(slot[1]);
    if !(2..=18).contains(&secondaries) || slot.len() < (secondaries + 1) * 32 {
        return None;
    }
    let set = &slot[..(secondaries + 1) * 32];
    let stream = &set[32..64];
    if stream[0] != 0x40 | in_use {
        return None;
    }
    let name_len = usize::from(stream[3]);
    let name_entries = name_len.div_ceil(15);
    if name_len == 0 || name_entries + 1 > secondaries {
        return None;
    }
    // Deleting a file only clears the in-use bits; the checksum was taken
    // with them set.
    let mut sum = 0u16;
    for (i, &b) in set.iter().enumerate() {
        if i == 2 || i == 3 {
            continue;
        }
        let b = if i % 32 == 0 { b | 0x80 } else { b };
        sum = sum.rotate_right(1).wrapping_add(u16::from(b));
    }
    if sum != u16::from_le_bytes([set[2], set[3]]) {
        return None;
    }
    let mut units = Vec::with_capacity(name_len);
    for k in 0..name_entries {
        let e = &set[(2 + k) * 32..(3 + k) * 32];
        if e[0] != 0x41 | in_use {
            return None;
        }
        for pair in e[2..32].as_chunks::<2>().0 {
            if units.len() < name_len {
                units.push(u16::from_le_bytes(*pair));
            }
        }
    }
    let name = String::from_utf16(&units).ok()?;
    if name.chars().any(|c| c < ' ' || "/\\:*?\"<>|".contains(c)) || name == "." || name == ".." {
        return None;
    }
    let ts = u32::from_le_bytes(set[12..16].try_into().unwrap());
    Some(ExSet {
        offset,
        name,
        is_dir: u16::from_le_bytes([set[4], set[5]]) & 0x10 != 0,
        first: u32::from_le_bytes(stream[20..24].try_into().unwrap()),
        len: u64::from_le_bytes(stream[24..32].try_into().unwrap()),
        contiguous: stream[1] & 0x02 != 0,
        modified: local_to_utc(
            dos_time_to_unix((ts >> 16) as u16, ts as u16),
            Some(set[23]),
            machine_offset,
        ),
    })
}

/// Cluster sizes FAT and exFAT volumes are formatted with.
fn cluster_sizes(max: u64) -> impl Iterator<Item = u64> {
    (0..17).map(|k| 512u64 << k).filter(move |&s| s <= max)
}

/// The most layouts looked at by their files' contents.
const MAX_LAYOUTS: usize = 128;
/// Files whose start is checked to tell layouts apart.
const MAX_SAMPLES: usize = 16;

/// Of the `(cluster size, cluster 2 offset)` layouts the most folders agree
/// on, the one under which most `samples` (extension, first cluster) start
/// the way their type should. The current layout, then bigger clusters, win
/// a tie.
fn choose_layout(
    dev: &dyn BlockDevice,
    votes: HashMap<(u64, u64), usize>,
    current: Option<(u64, u64)>,
    samples: &[(String, u32)],
) -> Option<(u64, u64)> {
    let top = *votes.values().max()?;
    let mut layouts: Vec<(u64, u64)> = votes
        .into_iter()
        .filter(|&(_, n)| n == top)
        .map(|(g, _)| g)
        .collect();
    layouts.sort_unstable_by_key(|&g| (Some(g) != current, std::cmp::Reverse(g.0), g.1));
    layouts.truncate(MAX_LAYOUTS);
    if samples.is_empty() || layouts.len() == 1 {
        return layouts.first().copied();
    }
    let mut best = (layouts[0], 0);
    for g in layouts {
        let hits = samples
            .iter()
            .filter(|(ext, first)| {
                dev.read_at(g.1 + u64::from(first - 2) * g.0, 16)
                    .is_ok_and(|head| starts_like(ext, &head) == Some(true))
            })
            .count();
        if hits > best.1 {
            best = (g, hits);
            if hits == samples.len() {
                break;
            }
        }
    }
    Some(best.0)
}

/// `(extension, first cluster)` of up to [`MAX_SAMPLES`] files whose type
/// has a fixed start.
fn samples<'a>(files: impl Iterator<Item = (&'a str, u32)>) -> Vec<(String, u32)> {
    files
        .filter(|&(_, first)| first >= 2)
        .filter_map(|(name, first)| {
            let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
            starts_like(&ext, &[])?;
            Some((ext, first))
        })
        .take(MAX_SAMPLES)
        .collect()
}

/// Which folder a cluster of entries belongs to: a found one, or one known
/// only from its clusters, named by its first.
#[derive(Clone, Copy)]
enum Home {
    Found(usize),
    Loose(u64),
}

/// A folder whose entries go on past the clusters found for it.
struct Unfinished {
    home: Home,
    last: u64,
    /// Clusters still to come, when the folder's size is known.
    left: Option<u64>,
}

/// Gives each of `loose` (sorted) to the unfinished folder that ends closest
/// before it; one with none before it starts a folder of its own. A folder of
/// unknown size is finished by a cluster for which `ends` is true.
fn continue_folders(
    unfinished: Vec<Unfinished>,
    loose: &[u64],
    ends: &dyn Fn(u64) -> bool,
) -> Vec<(u64, Home)> {
    let mut by_end: BTreeMap<u64, Vec<Unfinished>> = BTreeMap::new();
    for u in unfinished {
        by_end.entry(u.last).or_default().push(u);
    }
    let mut taken = Vec::new();
    for &c in loose {
        let Some((&end, _)) = by_end.range(..c).next_back() else {
            taken.push((c, Home::Loose(c)));
            if !ends(c) {
                by_end.entry(c).or_default().push(Unfinished {
                    home: Home::Loose(c),
                    last: c,
                    left: None,
                });
            }
            continue;
        };
        let list = by_end.get_mut(&end).unwrap();
        let mut u = list.pop().unwrap();
        if list.is_empty() {
            by_end.remove(&end);
        }
        taken.push((c, u.home));
        u.last = c;
        u.left = u.left.map(|n| n.saturating_sub(1));
        let done = match u.left {
            Some(n) => n == 0,
            None => ends(c),
        };
        if !done {
            by_end.entry(c).or_default().push(u);
        }
    }
    taken
}

/// Where found files go: the device, what is in use now, and the list.
struct Out<'a> {
    dev: &'a dyn BlockDevice,
    total: u64,
    live: &'a dyn Fn(u64) -> bool,
    entries: Vec<RecoveredEntry>,
}

struct OldFile<'a> {
    path: String,
    name: &'a str,
    first: u32,
    size: u64,
    modified: i64,
    kind: FileSystemKind,
}

impl Out<'_> {
    /// Adds a file stored as one run of clusters from `first`.
    fn push(&mut self, f: OldFile, (cluster, base): (u64, u64)) {
        let ext = f
            .name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let start = base + u64::from(f.first.saturating_sub(2)) * cluster;
        let clusters = f.size.div_ceil(cluster).max(1);
        let (health, payload) = if f.size == 0 {
            (FileHealth::ZeroByte, FilePayload::Empty)
        } else if f.first < 2 || start >= self.total {
            (FileHealth::PartialOrCorrupted, FilePayload::Empty)
        } else {
            let end = (start + clusters * cluster).min(self.total);
            let reused = (0..clusters.min(4096))
                .map(|i| start + i * cluster)
                .take_while(|&o| o < end)
                .any(self.live);
            let head = self
                .dev
                .read_at(start, (f.size as usize).min(4096))
                .unwrap_or_default();
            let health = if end < start + f.size {
                FileHealth::PartialOrCorrupted
            } else if reused {
                FileHealth::Overwritten
            } else if !head.is_empty() && head.iter().all(|&b| b == 0) {
                FileHealth::LikelyTrimmedZero
            } else if starts_like(&ext, &head) == Some(false) {
                // A fragmented file, or one whose clusters were reused and freed.
                FileHealth::PartialOrCorrupted
            } else {
                FileHealth::Intact
            };
            (
                health,
                FilePayload::Extents {
                    runs: vec![(Some(start), (start + f.size).min(end) - start)],
                    unit_bytes: 1,
                    file_size: f.size,
                    compressed: false,
                    compression_unit_bytes: 0,
                },
            )
        };
        let source = if f.kind == FileSystemKind::ExFat {
            EntrySource::ExFat(f.first)
        } else {
            EntrySource::Fat32(f.first)
        };
        self.entries.push(RecoveredEntry {
            id: 0,
            rel_path: format!("{FOLDER}/{}", f.path),
            category: FileCategory::from_ext(&ext),
            ext,
            size: f.size,
            modified_unix: f.modified,
            fs_kind: f.kind,
            health,
            source,
            payload,
        });
    }
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

// =================================== FAT ===================================

fn fat_files(
    out: &mut Out,
    dirs: Vec<FatDir>,
    sectors: &[u64],
    current: Option<(u64, u64)>,
    machine_offset: i64,
    cancel: &AtomicBool,
) {
    // Each folder says which cluster it is: those that agree give the layout.
    let mut votes: HashMap<(u64, u64), usize> = HashMap::new();
    for d in &dirs {
        for size in cluster_sizes(64 * 1024) {
            let Some(base) = d.offset.checked_sub(u64::from(d.cluster - 2) * size) else {
                continue;
            };
            if base.is_multiple_of(512) {
                *votes.entry((size, base)).or_default() += 1;
            }
        }
    }
    // Files listed in the folders' first sectors, which are where they are
    // whatever the layout.
    let firsts: Vec<Vec<u8>> = dirs
        .iter()
        .take(MAX_SAMPLES)
        .map(|d| out.dev.read_at(d.offset, 512).unwrap_or_default())
        .collect();
    let named: Vec<(String, u32)> = firsts
        .iter()
        .flat_map(|b| fat_dir_entries(b))
        .filter(|(e, _)| e[11] & 0x10 == 0)
        .map(|(e, name)| (name, first_cluster(e)))
        .collect();
    let samples = samples(named.iter().map(|(n, c)| (n.as_str(), *c)));
    // With no old folder to go by, loose entries are read in the current layout.
    let Some((cluster, base)) = choose_layout(out.dev, votes, current, &samples).or(current) else {
        return;
    };
    let dev = out.dev;
    let at = |c: u64| base + (c - 2) * cluster;
    let read = |c: u64| dev.read_at(at(c), cluster as usize).unwrap_or_default();
    let ended =
        |b: &[u8]| b.len() < cluster as usize || b.as_chunks::<32>().0.iter().any(|e| e[0] == 0);
    // A folder elsewhere belongs to some other, older file system.
    let mut by_cluster: HashMap<u32, FatDir> = HashMap::new();
    for d in dirs
        .into_iter()
        .filter(|d| d.offset == at(u64::from(d.cluster)))
    {
        by_cluster.entry(d.cluster).or_insert(d);
    }
    let mut starts: Vec<u32> = by_cluster.keys().copied().collect();
    starts.sort_unstable();

    // Each folder's clusters: its first one and the ones right behind it that
    // go on with its entries.
    let mut folders: Vec<Vec<u64>> = Vec::new();
    let mut owned: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut unfinished = Vec::new();
    for &c in &starts {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let c = u64::from(c);
        let mut mine = vec![c];
        let mut done = ended(&read(c));
        while !done && (mine.len() as u64) < MAX_DIR_CLUSTERS {
            let next = c + mine.len() as u64;
            if by_cluster.contains_key(&(next as u32)) {
                break;
            }
            let b = read(next);
            if b.is_empty() || !fat_entries_here(&b) {
                break;
            }
            done = ended(&b);
            mine.push(next);
        }
        owned.extend(mine.iter().copied());
        if !done {
            unfinished.push(Unfinished {
                home: Home::Found(folders.len()),
                last: *mine.last().unwrap(),
                left: None,
            });
        }
        folders.push(mine);
    }

    // Other clusters that start with folder entries.
    let mut loose: Vec<u64> = sectors
        .iter()
        .filter(|&&s| s >= base && (s - base).is_multiple_of(cluster))
        .map(|&s| (s - base) / cluster + 2)
        .filter(|c| !owned.contains(c))
        .collect();
    loose.sort_unstable();
    loose.dedup();
    loose.retain(|&c| fat_entries_here(&read(c)));
    let mut orphan_groups: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (c, home) in continue_folders(unfinished, &loose, &|c| ended(&read(c))) {
        match home {
            Home::Found(f) => folders[f].push(c),
            Home::Loose(first) => orphan_groups.entry(first).or_default().push(c),
        }
    }

    let bytes_of =
        |clusters: &[u64]| -> Vec<u8> { clusters.iter().flat_map(|&c| read(c)).collect() };
    let listed: Vec<(Option<u32>, String, Vec<u8>)> = starts
        .iter()
        .zip(&folders)
        .map(|(&c, cl)| (Some(c), String::new(), bytes_of(cl)))
        .chain(
            orphan_groups
                .iter()
                .map(|(first, cl)| (None, format!("Folder_{first}"), bytes_of(cl))),
        )
        .collect();

    // Folder names, from the entry that points at each folder (its parent's
    // first, when that was found).
    let mut names: HashMap<u32, (bool, String)> = HashMap::new();
    for (c, _, bytes) in &listed {
        for (e, name) in fat_dir_entries(bytes) {
            let first = first_cluster(e);
            if e[11] & 0x10 == 0 || !by_cluster.contains_key(&first) {
                continue;
            }
            let from_parent = Some(by_cluster[&first].parent) == *c;
            if !matches!(names.get(&first), Some((true, _))) {
                names.insert(first, (from_parent, name));
            }
        }
    }
    let mut paths: HashMap<u32, String> = HashMap::new();

    for (c, orphan_name, bytes) in &listed {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let folder = match c {
            Some(c) => fat_path(*c, &by_cluster, &names, &mut paths, 0),
            None => orphan_name.clone(),
        };
        for (e, name) in fat_dir_entries(bytes) {
            if e[11] & 0x10 != 0 {
                continue;
            }
            let time = u16::from_le_bytes([e[22], e[23]]);
            let date = u16::from_le_bytes([e[24], e[25]]);
            out.push(
                OldFile {
                    path: join(&folder, &name),
                    name: &name,
                    first: first_cluster(e),
                    size: u64::from(u32::from_le_bytes(e[28..32].try_into().unwrap())),
                    modified: local_to_utc(dos_time_to_unix(date, time), None, machine_offset),
                    kind: FileSystemKind::Fat32,
                },
                (cluster, base),
            );
        }
    }
}

/// The path of FAT folder `c` below [`FOLDER`]. A folder whose parent was the
/// old root, or was not found, starts the path.
fn fat_path(
    c: u32,
    dirs: &HashMap<u32, FatDir>,
    names: &HashMap<u32, (bool, String)>,
    paths: &mut HashMap<u32, String>,
    depth: usize,
) -> String {
    if let Some(p) = paths.get(&c) {
        return p.clone();
    }
    let name = names
        .get(&c)
        .map_or_else(|| format!("Folder_{c}"), |(_, n)| n.clone());
    let parent = dirs.get(&c).map_or(0, |d| d.parent);
    let path = if parent < 2 || parent == c || depth > 64 {
        name
    } else {
        join(&fat_path(parent, dirs, names, paths, depth + 1), &name)
    };
    paths.insert(c, path.clone());
    path
}

// ================================== exFAT ==================================

fn exfat_files(out: &mut Out, sets: Vec<ExSet>, current: Option<(u64, u64)>, cancel: &AtomicBool) {
    if sets.is_empty() {
        return;
    }
    let spots: std::collections::HashSet<u64> = sets.iter().map(|s| s.offset).collect();
    let mut seen_first = std::collections::HashSet::new();
    let folders: Vec<usize> = (0..sets.len())
        .filter(|&i| {
            sets[i].is_dir
                && sets[i].first >= 2
                && sets[i].len > 0
                && seen_first.insert(sets[i].first)
        })
        .collect();

    // A folder's first entry set sits at the start of its first cluster: the
    // layout under which most folders land on a found set is the old one.
    let mut layout = current;
    if !folders.is_empty() {
        let mut starts: Vec<u64> = spots
            .iter()
            .copied()
            .filter(|o| o.is_multiple_of(512))
            .collect();
        starts.sort_unstable();
        starts.truncate(VOTE_SPOTS);
        let mut candidates: HashMap<(u64, u64), usize> = HashMap::new();
        for size in cluster_sizes(32 << 20) {
            for &f in folders.iter().take(VOTERS) {
                let skip = u64::from(sets[f].first - 2) * size;
                for &o in &starts {
                    if let Some(base) = o.checked_sub(skip) {
                        *candidates.entry((size, base)).or_default() += 1;
                    }
                }
            }
        }
        // Every folder, not only the voters, decides among the best.
        let top = candidates.values().copied().max().unwrap_or(0);
        let mut scores: HashMap<(u64, u64), usize> = HashMap::new();
        for g in candidates
            .into_iter()
            .filter(|&(_, n)| n == top)
            .map(|(g, _)| g)
            .chain(current)
        {
            let (size, base) = g;
            let hits = folders
                .iter()
                .filter(|&&f| spots.contains(&(base + u64::from(sets[f].first - 2) * size)))
                .count();
            if hits > 0 {
                scores.insert(g, hits);
            }
        }
        let samples = samples(
            sets.iter()
                .filter(|s| !s.is_dir && s.len >= 16)
                .map(|s| (s.name.as_str(), s.first)),
        );
        layout = choose_layout(out.dev, scores, current, &samples).or(current);
    }
    let Some((cluster, base)) = layout else {
        return;
    };
    let cluster_of = |off: u64| off.saturating_sub(base) / cluster + 2;
    let set_clusters: std::collections::HashSet<u64> =
        sets.iter().map(|s| cluster_of(s.offset)).collect();

    // Each folder's clusters: all of its size when it was stored in one run,
    // else the ones from its first that hold entry sets, and the rest later.
    let mut owner: HashMap<u64, usize> = HashMap::new();
    let mut unfinished = Vec::new();
    for &f in &folders {
        let first = u64::from(sets[f].first);
        let need = sets[f].len.div_ceil(cluster).clamp(1, MAX_DIR_CLUSTERS);
        let mut have = 1;
        if sets[f].contiguous {
            have = need;
        } else {
            while have < need && set_clusters.contains(&(first + have)) {
                have += 1;
            }
        }
        for c in first..first + have {
            owner.entry(c).or_insert(f);
        }
        if have < need {
            unfinished.push(Unfinished {
                home: Home::Found(f),
                last: first + have - 1,
                left: Some(need - have),
            });
        }
    }
    let mut loose: Vec<u64> = set_clusters
        .iter()
        .copied()
        .filter(|c| !owner.contains_key(c))
        .collect();
    loose.sort_unstable();
    // A folder's last cluster ends with an empty slot.
    let ended = |c: u64| {
        out.dev
            .read_at(base + (c - 2) * cluster, cluster as usize)
            .map_or(true, |b| b.as_chunks::<32>().0.iter().any(|e| e[0] == 0))
    };
    // Sets in no found folder sat in a folder of the old root.
    let mut group: HashMap<u64, u64> = HashMap::new();
    for (c, home) in continue_folders(unfinished, &loose, &ended) {
        match home {
            Home::Found(f) => {
                owner.insert(c, f);
            }
            Home::Loose(first) => {
                group.insert(c, first);
            }
        }
    }
    let holder = |off: u64| owner.get(&cluster_of(off)).copied();

    let mut paths: HashMap<usize, String> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for s in &sets {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if s.is_dir {
            continue;
        }
        let folder = exfat_folder(s.offset, &sets, &holder, &group, &cluster_of, &mut paths, 0);
        if !seen.insert((folder.clone(), s.name.clone(), s.first, s.len)) {
            continue;
        }
        out.push(
            OldFile {
                path: join(&folder, &s.name),
                name: &s.name,
                first: s.first,
                size: s.len,
                modified: s.modified,
                kind: FileSystemKind::ExFat,
            },
            (cluster, base),
        );
    }
}

/// The path of the exFAT folder holding the entry set at `off`.
fn exfat_folder(
    off: u64,
    sets: &[ExSet],
    holder: &dyn Fn(u64) -> Option<usize>,
    group: &HashMap<u64, u64>,
    cluster_of: &dyn Fn(u64) -> u64,
    paths: &mut HashMap<usize, String>,
    depth: usize,
) -> String {
    let Some(f) = holder(off) else {
        let c = cluster_of(off);
        return format!("Folder_{}", group.get(&c).copied().unwrap_or(c));
    };
    if let Some(p) = paths.get(&f) {
        return p.clone();
    }
    let parent = if depth > 64 || holder(sets[f].offset) == Some(f) {
        String::new()
    } else {
        exfat_folder(
            sets[f].offset,
            sets,
            holder,
            group,
            cluster_of,
            paths,
            depth + 1,
        )
    };
    let path = join(&parent, &sets[f].name);
    paths.insert(f, path.clone());
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::recover::read_entry_bytes;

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

    fn run(img: Vec<u8>, kind: FileSystemKind) -> (Arc<dyn BlockDevice>, Vec<RecoveredEntry>) {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
        let mut c = Collector::new(&dev, kind);
        let all = dev.read_at(0, dev.total_size() as usize).unwrap();
        // Fed in two pieces, as the whole-volume read hands them over.
        let half = all.len() / 2;
        c.feed(0, &all, half);
        c.feed(half as u64, &all[half..], all.len() - half);
        let (entries, warnings) = c.finish(&dev, kind, &AtomicBool::new(false));
        if !entries.is_empty() {
            assert!(
                warnings[0].starts_with("Old file records: "),
                "{warnings:?}"
            );
        }
        (dev, entries)
    }

    fn find<'a>(entries: &'a [RecoveredEntry], path: &str) -> &'a RecoveredEntry {
        entries
            .iter()
            .find(|e| e.rel_path == path)
            .unwrap_or_else(|| {
                let all: Vec<_> = entries.iter().map(|e| &e.rel_path).collect();
                panic!("{path} not in {all:?}")
            })
    }

    // ---------------------------------- FAT ----------------------------------

    const CL: usize = 512;
    const DATA: usize = 10 * 512;

    fn put(img: &mut [u8], cluster: usize, slot: usize, e: &[u8; 32]) {
        let at = DATA + (cluster - 2) * CL + slot * 32;
        img[at..at + 32].copy_from_slice(e);
    }

    fn sfn(name: &[u8; 11], attr: u8, first: u32, size: u32) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[..11].copy_from_slice(name);
        e[11] = attr;
        e[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e
    }

    fn lfn(seq: u8, chk: u8, part: &[u16]) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[0] = seq;
        e[11] = 0x0F;
        e[13] = chk;
        let mut units = part.to_vec();
        if units.len() < 13 {
            units.push(0);
        }
        units.resize(13, 0xFFFF);
        for (i, off) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]
            .into_iter()
            .enumerate()
        {
            e[off..off + 2].copy_from_slice(&units[i].to_le_bytes());
        }
        e
    }

    /// A freshly formatted FAT32 volume (512-byte clusters, empty root at
    /// cluster 2) that still holds an old folder from before the format:
    /// cluster 10, full, with its last entries in cluster 60 and a sub-folder
    /// at cluster 40. Cluster 59 is in use again.
    fn formatted_fat32() -> Vec<u8> {
        let mut img = vec![0u8; 1024 * 512];
        img[11..13].copy_from_slice(&512u16.to_le_bytes());
        img[13] = 1;
        img[14..16].copy_from_slice(&2u16.to_le_bytes()); // reserved
        img[16] = 1; // FATs
        img[32..36].copy_from_slice(&1024u32.to_le_bytes()); // total sectors
        img[36..40].copy_from_slice(&8u32.to_le_bytes()); // FAT size
        img[44..48].copy_from_slice(&2u32.to_le_bytes()); // root cluster
        img[82..90].copy_from_slice(b"FAT32   ");
        img[510] = 0x55;
        img[511] = 0xAA;
        let fat = 2 * 512;
        for c in [0usize, 1, 2, 59] {
            img[fat + c * 4..fat + c * 4 + 4].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        }

        put(&mut img, 10, 0, &sfn(b".          ", 0x10, 10, 0));
        put(&mut img, 10, 1, &sfn(b"..         ", 0x10, 0, 0));
        let short = *b"HOLIDA~1JPG";
        let chk = sfn_checksum(&short);
        let long: Vec<u16> = "holiday photo.jpg".encode_utf16().collect();
        put(&mut img, 10, 2, &lfn(0x42, chk, &long[13..]));
        put(&mut img, 10, 3, &lfn(0x01, chk, &long[..13]));
        put(&mut img, 10, 4, &sfn(&short, 0x20, 20, 600));
        put(&mut img, 10, 5, &sfn(b"SUB        ", 0x10, 40, 0));
        for i in 0..10u8 {
            let mut name = *b"F0      TXT";
            name[1] = b'0' + i;
            put(
                &mut img,
                10,
                6 + i as usize,
                &sfn(&name, 0x20, 50 + u32::from(i), 5),
            );
            let at = DATA + (48 + i as usize) * CL;
            img[at..at + 5].copy_from_slice(b"hello");
        }
        put(&mut img, 60, 0, &sfn(b"LAST    TXT", 0x20, 70, 4));
        put(&mut img, 40, 0, &sfn(b".          ", 0x10, 40, 0));
        put(&mut img, 40, 1, &sfn(b"..         ", 0x10, 10, 0));
        put(&mut img, 40, 2, &sfn(b"DEEP    BIN", 0x20, 45, 3));

        let photo = DATA + 18 * CL;
        img[photo..photo + 4].copy_from_slice(b"\xFF\xD8\xFF\xE0");
        img[photo + 4..photo + 600].fill(0x5A);
        let deep = DATA + 43 * CL;
        img[deep..deep + 3].copy_from_slice(b"abc");
        let last = DATA + 68 * CL;
        img[last..last + 4].copy_from_slice(b"last");
        img
    }

    #[test]
    fn fat32_folders_from_before_a_format_come_back() {
        let (dev, entries) = run(formatted_fat32(), FileSystemKind::Fat32);
        assert_eq!(
            entries.len(),
            13,
            "{:?}",
            entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
        );

        let photo = find(&entries, "_OldRecords/Folder_10/holiday photo.jpg");
        assert_eq!(photo.health, FileHealth::Intact);
        let bytes = read_entry_bytes(dev.as_ref(), photo, 1 << 20).unwrap();
        assert_eq!(bytes.len(), 600);
        assert!(bytes.starts_with(b"\xFF\xD8\xFF\xE0"));

        let deep = find(&entries, "_OldRecords/Folder_10/SUB/DEEP.BIN");
        assert_eq!(read_entry_bytes(dev.as_ref(), deep, 16).unwrap(), b"abc");
        // The folder's later cluster, away from its first one.
        let last = find(&entries, "_OldRecords/Folder_10/LAST.TXT");
        assert_eq!(read_entry_bytes(dev.as_ref(), last, 16).unwrap(), b"last");

        assert_eq!(
            find(&entries, "_OldRecords/Folder_10/F0.TXT").health,
            FileHealth::Intact
        );
        // Its cluster belongs to a file of the new file system now.
        assert_eq!(
            find(&entries, "_OldRecords/Folder_10/F9.TXT").health,
            FileHealth::Overwritten
        );
    }

    #[test]
    fn fat32_folders_of_the_current_file_system_are_left_to_the_normal_scan() {
        let mut img = formatted_fat32();
        // The old folder at cluster 10 is the live "PHOTOS" in the root now.
        put(&mut img, 2, 0, &sfn(b"PHOTOS     ", 0x10, 10, 0));
        for c in [10usize, 40] {
            let fat = 2 * 512 + c * 4;
            img[fat..fat + 4].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        }
        let (_, entries) = run(img, FileSystemKind::Fat32);
        assert!(
            entries.iter().all(|e| !e.rel_path.contains("SUB/")),
            "{:?}",
            entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
        );
    }

    #[test]
    fn fat32_layout_is_taken_from_the_old_folders() {
        // The old volume used 2048-byte clusters from the same data start.
        let mut img = formatted_fat32();
        img[DATA + 8 * CL..DATA + 80 * CL].fill(0);
        let at = |c: usize| DATA + (c - 2) * 2048;
        img[at(10)..at(10) + 32].copy_from_slice(&sfn(b".          ", 0x10, 10, 0));
        img[at(10) + 32..at(10) + 64].copy_from_slice(&sfn(b"..         ", 0x10, 0, 0));
        img[at(10) + 64..at(10) + 96].copy_from_slice(&sfn(b"PIC     PNG", 0x20, 12, 8));
        img[at(12)..at(12) + 8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        img[at(11)..at(11) + 32].copy_from_slice(&sfn(b".          ", 0x10, 11, 0));
        img[at(11) + 32..at(11) + 64].copy_from_slice(&sfn(b"..         ", 0x10, 0, 0));
        let (dev, entries) = run(img, FileSystemKind::Fat32);
        let pic = find(&entries, "_OldRecords/Folder_10/PIC.PNG");
        assert_eq!(pic.health, FileHealth::Intact);
        assert_eq!(
            read_entry_bytes(dev.as_ref(), pic, 8).unwrap(),
            b"\x89PNG\r\n\x1a\n"
        );
    }

    // --------------------------------- exFAT ---------------------------------

    const HEAP: usize = 16 * 512;

    /// An exFAT entry set; `in_use` false marks it deleted.
    fn set(name: &str, attrs: u16, first: u32, len: u64, in_use: bool) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let names = units.len().div_ceil(15);
        let mut b = vec![0u8; (2 + names) * 32];
        b[0] = 0x85;
        b[1] = (1 + names) as u8;
        b[4..6].copy_from_slice(&attrs.to_le_bytes());
        b[12..16].copy_from_slice(&0x5A21_6000u32.to_le_bytes());
        b[23] = 0x80;
        b[32] = 0xC0;
        b[33] = 0x03;
        b[35] = units.len() as u8;
        b[40..48].copy_from_slice(&len.to_le_bytes());
        b[52..56].copy_from_slice(&first.to_le_bytes());
        b[56..64].copy_from_slice(&len.to_le_bytes());
        for k in 0..names {
            let e = (2 + k) * 32;
            b[e] = 0xC1;
            for (i, u) in units.iter().skip(k * 15).take(15).enumerate() {
                b[e + 2 + i * 2..e + 4 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        let mut sum = 0u16;
        for (i, &x) in b.iter().enumerate() {
            if i != 2 && i != 3 {
                sum = sum.rotate_right(1).wrapping_add(u16::from(x));
            }
        }
        b[2..4].copy_from_slice(&sum.to_le_bytes());
        if !in_use {
            for e in b.chunks_mut(32) {
                e[0] &= 0x7F;
            }
        }
        b
    }

    fn at_cluster(img: &mut [u8], cluster: usize, slot: usize, bytes: &[u8]) {
        let at = HEAP + (cluster - 2) * 512 + slot * 32;
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// A freshly formatted exFAT volume (512-byte clusters; root at 2, bitmap
    /// at 3) with old entry sets: a folder of the old root at cluster 20 with
    /// a deleted "a.jpg" and the folder "Inner" (cluster 25) holding "b.txt",
    /// whose cluster 90 is in use again.
    fn formatted_exfat() -> Vec<u8> {
        let mut img = vec![0u8; 512 * 512];
        img[3..11].copy_from_slice(b"EXFAT   ");
        img[80..84].copy_from_slice(&4u32.to_le_bytes());
        img[84..88].copy_from_slice(&4u32.to_le_bytes());
        img[88..92].copy_from_slice(&16u32.to_le_bytes());
        img[92..96].copy_from_slice(&400u32.to_le_bytes());
        img[96..100].copy_from_slice(&2u32.to_le_bytes());
        img[108] = 9;
        img[109] = 0;
        let fat = 4 * 512;
        for c in [2usize, 3] {
            img[fat + c * 4..fat + c * 4 + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        }
        let mut bitmap = [0u8; 32];
        bitmap[0] = 0x81;
        bitmap[20..24].copy_from_slice(&3u32.to_le_bytes());
        bitmap[24..32].copy_from_slice(&50u64.to_le_bytes());
        at_cluster(&mut img, 2, 0, &bitmap);
        let bm = HEAP + 512;
        img[bm] = 0x03; // clusters 2 and 3
        img[bm + 11] = 0x01; // cluster 90

        at_cluster(&mut img, 20, 0, &set("a.jpg", 0x20, 30, 100, false));
        at_cluster(&mut img, 20, 3, &set("Inner", 0x10, 25, 512, true));
        at_cluster(&mut img, 25, 0, &set("b.txt", 0x20, 90, 5, true));
        at_cluster(&mut img, 30, 0, b"\xFF\xD8\xFF\xE0exfat");
        img
    }

    #[test]
    fn exfat_entry_sets_from_before_a_format_come_back() {
        let (dev, entries) = run(formatted_exfat(), FileSystemKind::ExFat);
        assert_eq!(entries.len(), 2);
        let a = find(&entries, "_OldRecords/Folder_20/a.jpg");
        assert_eq!(a.health, FileHealth::Intact);
        assert_eq!(a.fs_kind, FileSystemKind::ExFat);
        assert!(read_entry_bytes(dev.as_ref(), a, 1024)
            .unwrap()
            .starts_with(b"\xFF\xD8\xFF\xE0exfat"));
        assert_eq!(
            find(&entries, "_OldRecords/Folder_20/Inner/b.txt").health,
            FileHealth::Overwritten
        );
    }

    #[test]
    fn exfat_sets_left_in_the_new_fat_area_come_back() {
        // A reformat with smaller clusters grows the FAT over old folders. An
        // exFAT format leaves the unused part of its FAT as it was, so their
        // entry sets are still there, in front of the new data area.
        let mut img = formatted_exfat();
        let at = 6 * 512;
        let old = set("c.jpg", 0x20, 30, 100, true);
        img[at..at + old.len()].copy_from_slice(&old);
        let (_, entries) = run(img, FileSystemKind::ExFat);
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().any(|e| e.rel_path.ends_with("/c.jpg")));
    }

    #[test]
    fn exfat_sets_with_a_wrong_checksum_are_ignored() {
        let mut img = formatted_exfat();
        let name = HEAP + 18 * 512 + 2 * 32 + 2;
        img[name] ^= 1; // "a.jpg" -> "`.jpg", checksum no longer matches
        let (_, entries) = run(img, FileSystemKind::ExFat);
        assert!(entries.iter().all(|e| !e.rel_path.ends_with(".jpg")));
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn a_folder_goes_on_in_the_nearest_loose_cluster_after_it() {
        let u = vec![
            Unfinished {
                home: Home::Found(0),
                last: 10,
                left: Some(1),
            },
            Unfinished {
                home: Home::Found(1),
                last: 30,
                left: None,
            },
        ];
        let got = continue_folders(u, &[5, 12, 31, 33, 40], &|c| c == 33);
        let homes: Vec<(u64, String)> = got
            .into_iter()
            .map(|(c, h)| {
                let h = match h {
                    Home::Found(f) => format!("found {f}"),
                    Home::Loose(first) => format!("loose {first}"),
                };
                (c, h)
            })
            .collect();
        assert_eq!(
            homes,
            [
                (5, "loose 5".to_string()),
                (12, "found 0".to_string()),
                (31, "found 1".to_string()),
                (33, "found 1".to_string()),
                (40, "loose 5".to_string()),
            ]
        );
    }
}
