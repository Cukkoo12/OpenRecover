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
//! A FAT32 format clears the FATs, so a folder's later clusters are matched to
//! it by position: each one goes to the unfinished folder that ends closest
//! before it, as files are mostly written forwards. Each file is read as one run
//! of clusters from its first one, the way most files on a card or stick are
//! stored; files whose start doesn't look like their type, or whose run goes
//! over the start of another, are marked as possibly damaged.
//!
//! An exFAT quick format leaves the links of the old FAT where they were, that
//! of an exFAT volume (even when the new clusters have another size) as well as
//! those of a FAT32 one. Files and folders are put together from it (see
//! [`old_fat`]); where a link is lost, the rest is guessed as above and the file
//! marked as possibly damaged.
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
    /// How much of `len` was ever written.
    written: u64,
    contiguous: bool,
    /// Not deleted before the format.
    in_use: bool,
    /// When it was created, for comparing: UTC seconds, then its 10 ms part.
    created: (i64, u8),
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
        progress_cb: &mut dyn FnMut(ScanEvent),
    ) -> (Vec<RecoveredEntry>, Vec<String>) {
        let in_current = |off: u64| {
            let i = self.current.partition_point(|r| r.0 <= off);
            i > 0 && off < self.current[i - 1].1
        };
        let alloc = AllocMap::build(dev, kind);
        let live = |off: u64| alloc.as_ref().is_some_and(|m| m.is_used(off));
        let any_live = |off: u64, len: u64| alloc.as_ref().is_some_and(|m| m.any_used(off, len));
        let old = |off: u64| !in_current(off) && !live(off);
        let geometry = current_geometry(dev.as_ref(), kind);
        let layout = geometry.as_ref().map(|g| (g.cluster, g.data));

        let fat_dirs: Vec<FatDir> = self
            .fat_dirs
            .into_iter()
            .filter(|d| old(d.offset))
            .collect();
        let fat_sectors: Vec<u64> = self.fat_sectors.into_iter().filter(|&s| old(s)).collect();
        // An exFAT format leaves the unused part of its FAT as it was, and that
        // of the clusters of its bitmap and upper-case table, which come before
        // its root folder. Old folders can still sit there, in space that counts
        // as in use. Entry sets are checksummed: nothing there passes by chance.
        let before_root = |off: u64| geometry.as_ref().is_some_and(|g| off < g.root);
        let ex_sets: Vec<ExSet> = self
            .ex_sets
            .into_iter()
            .filter(|s| !in_current(s.offset) && (!live(s.offset) || before_root(s.offset)))
            .collect();

        let mut out = Out {
            dev: dev.as_ref(),
            total: dev.total_size(),
            in_use: &any_live,
            entries: Vec::new(),
        };
        fat_files(
            &mut out,
            fat_dirs,
            &fat_sectors,
            layout,
            self.machine_offset,
            cancel,
            progress_cb,
        );
        exfat_files(&mut out, ex_sets, layout, self.machine_offset, cancel);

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

/// The current volume's layout.
struct Geometry {
    cluster: u64,
    /// The byte offset of cluster 2.
    data: u64,
    /// The byte offset of an exFAT root folder; that of `data` on FAT32.
    root: u64,
}

/// The current volume's layout, when it is FAT32 or exFAT.
fn current_geometry(dev: &dyn BlockDevice, kind: FileSystemKind) -> Option<Geometry> {
    let map = match kind {
        FileSystemKind::ExFat => exfat_allocation(dev),
        FileSystemKind::Fat32 => fat32_allocation(dev),
        _ => None,
    }?;
    Some(Geometry {
        cluster: map.cluster_size,
        data: map.data_offset,
        root: map.root.unwrap_or(map.data_offset),
    })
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
    let made = u32::from_le_bytes(set[8..12].try_into().unwrap());
    let ts = u32::from_le_bytes(set[12..16].try_into().unwrap());
    Some(ExSet {
        offset,
        name,
        is_dir: u16::from_le_bytes([set[4], set[5]]) & 0x10 != 0,
        first: u32::from_le_bytes(stream[20..24].try_into().unwrap()),
        len: u64::from_le_bytes(stream[24..32].try_into().unwrap()),
        written: u64::from_le_bytes(stream[8..16].try_into().unwrap()),
        contiguous: stream[1] & 0x02 != 0,
        in_use: in_use != 0,
        created: (
            local_to_utc(
                dos_time_to_unix((made >> 16) as u16, made as u16),
                Some(set[22]),
                machine_offset,
            ),
            set[20],
        ),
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
    /// Whether any of the `len` bytes at `off` is in use now.
    in_use: &'a dyn Fn(u64, u64) -> bool,
    entries: Vec<RecoveredEntry>,
}

struct OldFile<'a> {
    path: String,
    name: &'a str,
    first: u32,
    size: u64,
    modified: i64,
    kind: FileSystemKind,
    /// Its clusters, when it wasn't stored in one run.
    chain: Option<GoneChain>,
    /// Something says that it isn't whole, or not where it is taken to be.
    doubtful: bool,
}

impl Out<'_> {
    /// Adds a file, stored as one run of clusters from `first` unless it comes
    /// with a chain.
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
            let end = start
                .saturating_add(clusters.saturating_mul(cluster))
                .min(self.total);
            let whole_end = start.saturating_add(f.size);
            let (runs, reused, short) = match &f.chain {
                Some(c) => (
                    clusters_to_byte_runs(&c.clusters, base, cluster),
                    c.clusters
                        .iter()
                        .any(|&c| (self.in_use)(base + u64::from(c - 2) * cluster, cluster)),
                    !c.whole || (c.clusters.len() as u64) < clusters,
                ),
                None => (
                    vec![(Some(start), whole_end.min(end) - start)],
                    (self.in_use)(start, end - start),
                    end < whole_end,
                ),
            };
            let head = self
                .dev
                .read_at(start, (f.size as usize).min(4096))
                .unwrap_or_default();
            let health = if reused {
                FileHealth::Overwritten
            } else if short || f.doubtful {
                FileHealth::PartialOrCorrupted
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
                    runs,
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
    progress_cb: &mut dyn FnMut(ScanEvent),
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

    // The old FAT, when it is still there: told by the files in a few folders,
    // and in loose sectors, which may be all there is of the root folder.
    let count = out.total.saturating_sub(base) / cluster;
    let mut probes = Vec::new();
    let some_folders = starts.iter().take(VOTERS).map(|&c| read(u64::from(c)));
    let some_sectors = sectors
        .iter()
        .take(VOTE_SPOTS)
        .map(|&s| dev.read_at(s, 512).unwrap_or_default());
    for bytes in some_folders.chain(some_sectors) {
        for (e, _) in fat_dir_entries(&bytes) {
            let size = file_size(e);
            if e[0] != 0xE5 && e[11] & 0x10 == 0 && size > cluster {
                probes.push((first_cluster(e), size));
            }
        }
        if probes.len() >= FAT_PROBES {
            break;
        }
    }
    let mut links = old_fat(dev, (cluster, base), count, &probes, cancel)
        .map(|at| (at, FatLinks::new(dev, at)));

    // Each folder's clusters: those the old FAT links, else its first one and
    // the ones right behind it that go on with its entries.
    let mut folders: Vec<Vec<u64>> = Vec::new();
    let mut owned: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut unfinished = Vec::new();
    for &c in &starts {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if let Some((_, links)) = &mut links {
            if let Some(mine) = linked_folder(links, c, count) {
                owned.extend(mine.iter().copied());
                folders.push(mine);
                continue;
            }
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

    // Where files and folders start, which their entries tell for sure:
    // (cluster, deleted).
    let mut begins: Vec<(u32, bool)> = starts.iter().map(|&c| (c, false)).collect();
    for (_, _, bytes) in &listed {
        for (e, _) in fat_dir_entries(bytes) {
            if e[11] & 0x10 == 0 && file_size(e) > 0 {
                begins.push((first_cluster(e), e[0] == 0xE5));
            }
        }
    }
    begins.sort_unstable();
    // The clusters of a file, unless it is taken to be one run, and whether that
    // is doubtful.
    let in_use = out.in_use;
    let mut place = |first: u32, size: u64, deleted: bool| {
        let needed = clusters_for(size, cluster, count);
        if first < 2 || needed <= 1 {
            return (None, false);
        }
        if let Some((fat, links)) = &mut links {
            // Deleting a file clears its links.
            if links.get(first).is_some_and(|n| n != 0) {
                let chain =
                    gone_chain(Some(FatLinks::new(dev, *fat)), first, count, needed, &|c| {
                        in_use(at(u64::from(c)), cluster)
                    });
                return (Some(chain), false);
            }
            // Clusters in the run that belonged to other files.
            let last = u64::from(first) + needed as u64;
            if (u64::from(first)..last.min(count + 2))
                .any(|c| links.get(c as u32).is_some_and(|n| n != 0))
            {
                return (None, true);
            }
        }
        let from = begins.partition_point(|b| b.0 <= first);
        let crossed = begins[from..]
            .iter()
            .take_while(|b| u64::from(b.0 - first) < needed as u64)
            .any(|b| deleted || !b.1);
        (None, crossed)
    };

    let mut unplaced = Vec::new();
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
            let (first, size) = (first_cluster(e), file_size(e));
            let (chain, doubtful) = place(first, size, e[0] == 0xE5);
            if size > cluster && chain.as_ref().is_none_or(|c| !c.whole) {
                unplaced.push(out.entries.len());
            }
            out.push(
                OldFile {
                    path: join(&folder, &name),
                    name: &name,
                    first,
                    size,
                    modified: local_to_utc(dos_time_to_unix(date, time), None, machine_offset),
                    kind: FileSystemKind::Fat32,
                    chain,
                    doubtful,
                },
                (cluster, base),
            );
        }
    }
    // Videos whose links are gone say themselves where their pieces are.
    let starts = begins.iter().map(|b| b.0).collect();
    let volume = Volume {
        dev,
        base,
        cluster,
        count,
        in_use,
        starts: &starts,
    };
    let budget = count.saturating_mul(cluster).saturating_mul(3);
    stitch_videos(
        &volume,
        &mut out.entries,
        &unplaced,
        budget,
        cancel,
        progress_cb,
    );
}

fn file_size(e: &[u8]) -> u64 {
    u64::from(u32::from_le_bytes(e[28..32].try_into().unwrap()))
}

/// The clusters of the FAT32 folder that starts at `first`, when the old FAT
/// links them all.
fn linked_folder(links: &mut FatLinks, first: u32, count: u64) -> Option<Vec<u64>> {
    let mut clusters = vec![u64::from(first)];
    let mut cur = first;
    loop {
        let next = links.get(cur)?;
        if next == END_OF_CHAIN {
            return Some(clusters);
        }
        let valid = next >= 2 && u64::from(next) < count + 2;
        if !valid || clusters.len() as u64 >= MAX_DIR_CLUSTERS {
            return None;
        }
        clusters.push(u64::from(next));
        cur = next;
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

fn exfat_files(
    out: &mut Out,
    mut sets: Vec<ExSet>,
    current: Option<(u64, u64)>,
    machine_offset: i64,
    cancel: &AtomicBool,
) {
    if sets.is_empty() {
        return;
    }
    let spots: std::collections::HashSet<u64> = sets.iter().map(|s| s.offset).collect();
    let mut seen_first = std::collections::HashSet::new();
    let mut folders: Vec<usize> = (0..sets.len())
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
    // Files and folders that weren't stored in one run are put together from
    // the old FAT, where it is still there.
    let count = out.total.saturating_sub(base) / cluster;
    let probes: Vec<(u32, u64)> = sets
        .iter()
        .filter(|s| !s.contiguous && s.len > cluster)
        .map(|s| (s.first, s.len))
        .take(FAT_PROBES)
        .collect();
    let fat = old_fat(out.dev, (cluster, base), count, &probes, cancel);
    let chain_of = |out: &Out, s: &ExSet| {
        gone_chain(
            fat.map(|at| FatLinks::new(out.dev, at)),
            s.first,
            count,
            clusters_for(s.len, cluster, count),
            &|c| (out.in_use)(base + u64::from(c - 2) * cluster, cluster),
        )
    };
    let set_clusters: std::collections::HashSet<u64> =
        sets.iter().map(|s| cluster_of(s.offset)).collect();

    // Each folder's clusters: all of its size when it was stored in one run,
    // the ones the old FAT links when all of them are known, else the ones from
    // its first that hold entry sets, and the rest later.
    let mut owner: HashMap<u64, usize> = HashMap::new();
    let mut unfinished = Vec::new();
    let mut next = 0;
    while next < folders.len() {
        let f = folders[next];
        next += 1;
        let first = u64::from(sets[f].first);
        let need = sets[f].len.div_ceil(cluster).clamp(1, MAX_DIR_CLUSTERS);
        let mut have = 1;
        if !sets[f].contiguous {
            // Its clusters may count as in use (see `before_root`): what is
            // still in them is told by the entry sets' checksums.
            let chain = gone_chain(
                fat.map(|at| FatLinks::new(out.dev, at)),
                sets[f].first,
                count,
                clusters_for(sets[f].len, cluster, count),
                &|_| false,
            );
            if chain.whole {
                let mut mine = chain.clusters;
                mine.truncate(MAX_DIR_CLUSTERS as usize);
                for &c in &mine {
                    owner.entry(u64::from(c)).or_insert(f);
                }
                for s in split_sets(out.dev, &mine, (cluster, base), machine_offset) {
                    if s.is_dir && s.first >= 2 && s.len > 0 && seen_first.insert(s.first) {
                        folders.push(sets.len());
                    }
                    sets.push(s);
                }
                continue;
            }
        }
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
    let mut claims = Vec::new();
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
        let chain = (!s.contiguous && s.first >= 2 && s.len > 0).then(|| chain_of(out, s));
        let place_known = chain.as_ref().is_none_or(|c| c.whole);
        out.push(
            OldFile {
                path: join(&folder, &s.name),
                name: &s.name,
                first: s.first,
                size: s.len,
                modified: s.modified,
                kind: FileSystemKind::ExFat,
                chain,
                // Space was set aside for it, but not all of it was ever
                // written: a copy or download that was cut off.
                doubtful: s.written < s.len,
            },
            (cluster, base),
        );
        if place_known {
            claims.push(Claim {
                entry: out.entries.len() - 1,
                file: (s.first, s.len, s.created),
                rank: (s.in_use, s.created),
            });
        }
    }
    doubt_overwritten(&mut out.entries, claims, cluster);
}

/// An old file whose clusters are known, for [`doubt_overwritten`].
struct Claim {
    entry: usize,
    /// First cluster, size and creation time. Entries that agree on them are one
    /// file: moving or renaming it leaves its old entry behind.
    file: File,
    /// Which of two files in one place was written last: one that was still
    /// there at the format, else the one created later.
    rank: (bool, (i64, u8)),
}

type File = (u32, u64, (i64, u8));

/// Marks files as possibly damaged when a later file was stored on part of
/// their space before the format. The current file system knows nothing of
/// that: only the old entries tell.
fn doubt_overwritten(entries: &mut [RecoveredEntry], mut claims: Vec<Claim>, cluster: u64) {
    // The last written first, each file once, under its best rank.
    claims.sort_by_key(|c| std::cmp::Reverse(c.rank));
    let mut seen = std::collections::HashSet::new();
    let mut doubtful: std::collections::HashSet<File> = std::collections::HashSet::new();
    // The space taken so far: start -> (end, file, rank), without overlaps.
    let mut taken = BTreeMap::new();
    for c in claims.iter().filter(|c| seen.insert(c.file)) {
        let FilePayload::Extents { runs, .. } = &entries[c.entry].payload else {
            continue;
        };
        for &(start, len) in runs {
            let Some(start) = start else { continue };
            let end = start + len.next_multiple_of(cluster);
            let mut free = Vec::new();
            let mut at = start;
            let before = taken.range(..=start).next_back().map(|(&s, _)| s);
            for (&s, &(e, file, rank)) in taken.range(before.unwrap_or(start)..end) {
                if e <= start || file == c.file {
                    continue;
                }
                doubtful.insert(c.file);
                if rank == c.rank {
                    doubtful.insert(file);
                }
                if at < s {
                    free.push((at, s));
                }
                at = at.max(e);
            }
            if at < end {
                free.push((at, end));
            }
            for (s, e) in free {
                taken.insert(s, (e, c.file, c.rank));
            }
        }
    }
    for c in &claims {
        let health = &mut entries[c.entry].health;
        if *health == FileHealth::Intact && doubtful.contains(&c.file) {
            *health = FileHealth::PartialOrCorrupted;
        }
    }
}

/// The entry sets of a folder in more than one piece that start in one piece
/// and end in the next, which reading the volume in order doesn't put together.
fn split_sets(
    dev: &dyn BlockDevice,
    clusters: &[u32],
    (cluster, base): (u64, u64),
    machine_offset: i64,
) -> Vec<ExSet> {
    // The longest set: 19 entries of 32 bytes.
    let span = cluster.min(19 * 32);
    let at = |c: u32| base + u64::from(c - 2) * cluster;
    let mut found = Vec::new();
    for pair in clusters.windows(2).filter(|p| p[1] != p[0] + 1) {
        let tail_at = at(pair[0]) + cluster - span;
        let Ok(mut bytes) = dev.read_at(tail_at, span as usize) else {
            continue;
        };
        if bytes.len() != span as usize {
            continue;
        }
        bytes.extend(dev.read_at(at(pair[1]), span as usize).unwrap_or_default());
        for i in (0..span as usize).step_by(32) {
            let ends = i + (usize::from(bytes[i + 1]) + 1) * 32;
            if bytes[i] & 0x7F == 0x05 && ends > span as usize {
                found.extend(exfat_set(&bytes[i..], tail_at + i as u64, machine_offset));
            }
        }
    }
    found
}

/// How far in front of the old data area its FAT is looked for: enough for 64
/// million clusters.
const MAX_FAT_SPAN: u64 = 256 << 20;
/// The most files and folders whose chains tell the old FAT from others.
const FAT_PROBES: usize = 64;

/// Where the old volume's FAT starts, when its links are still there. A FAT
/// starts with a fixed pair of entries and sits in front of its data area
/// (`base`); with a new FAT there too, or a second copy, the one with the most
/// links for some old files (`probes`: first cluster and size) is taken.
fn old_fat(
    dev: &dyn BlockDevice,
    (cluster, base): (u64, u64),
    count: u64,
    probes: &[(u32, u64)],
    cancel: &AtomicBool,
) -> Option<u64> {
    const CHUNK: u64 = 1 << 20;
    // The top four bits of a FAT32 entry are undefined, and the two below them
    // in the second one tell whether the volume was cleanly removed.
    let starts_fat = |b: &[u8]| {
        b.len() >= 8
            && b[0] == 0xF8
            && b[1..3] == [0xFF; 2]
            && b[3] & 0x0F == 0x0F
            && b[4..7] == [0xFF; 3]
            && b[7] & 0x03 == 0x03
    };
    if probes.is_empty() {
        return None;
    }
    let mut best = None;
    let mut most = 0;
    // From a sector boundary, whatever the old data area's own alignment.
    let mut at = base.saturating_sub(MAX_FAT_SPAN) / 512 * 512;
    while at < base && !cancel.load(Ordering::Relaxed) {
        let buf = dev
            .read_at(at, (base - at).min(CHUNK) as usize)
            .unwrap_or_default();
        for (i, sector) in buf.chunks(512).enumerate() {
            if !starts_fat(sector) {
                continue;
            }
            let fat = at + i as u64 * 512;
            let links: usize = probes
                .iter()
                .map(|&(first, size)| {
                    let needed = clusters_for(size, cluster, count);
                    follow_fat32_chain(dev, fat, first, count, needed)
                        .len()
                        .saturating_sub(1)
                })
                .sum();
            if links > most {
                most = links;
                best = Some(fat);
            }
        }
        at += CHUNK;
    }
    best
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
        let (entries, warnings) = c.finish(&dev, kind, &AtomicBool::new(false), &mut |_| {});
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

    /// `formatted_fat32` after an exFAT format, which leaves the old FAT, with
    /// more files: "MOVIE.MP4" in clusters 80, 81, 100 and 90, "NEXT.MP4" in 82
    /// and 83, and two deleted ones, at 99 (in the movie's way) and 110.
    fn fat32_then_exfat() -> (Vec<u8>, Vec<u8>) {
        let mut img = formatted_fat32();
        put(&mut img, 60, 1, &sfn(b"MOVIE   MP4", 0x20, 80, 1800));
        put(&mut img, 60, 2, &sfn(b"NEXT    MP4", 0x20, 82, 1024));
        put(&mut img, 60, 3, &sfn(b"\xE5ONE    MP4", 0x20, 99, 1024));
        put(&mut img, 60, 4, &sfn(b"\xE5LAST   MP4", 0x20, 110, 1024));
        let mut movie = Vec::new();
        for (i, c) in [80usize, 81, 100, 90].into_iter().enumerate() {
            let mut piece = vec![i as u8 + 1; 512];
            if i == 0 {
                piece[..12].copy_from_slice(b"\0\0\0\x18ftypmp42");
            }
            img[DATA + (c - 2) * CL..DATA + (c - 1) * CL].copy_from_slice(&piece);
            movie.extend(piece);
        }
        movie.truncate(1800);
        for c in [82usize, 99, 110] {
            let at = DATA + (c - 2) * CL;
            img[at..at + 12].copy_from_slice(b"\0\0\0\x18ftypmp42");
            // Nothing else in it: 1000 unused bytes.
            img[at + 24..at + 32].copy_from_slice(b"\0\0\x03\xE8free");
        }
        let fat = 2 * 512;
        img[fat..fat + 8].copy_from_slice(&[0xF8, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F]);
        for chain in [&[80, 81, 100, 90][..], &[82, 83], &[10, 60], &[40], &[2]] {
            link(&mut img, fat, chain);
        }
        img[..512].fill(0);
        img[3..11].copy_from_slice(b"EXFAT   ");
        (img, movie)
    }

    #[test]
    fn fat32_files_in_pieces_follow_the_fat_an_exfat_format_left() {
        let (img, movie) = fat32_then_exfat();
        let (dev, entries) = run(img, FileSystemKind::ExFat);
        let get = |n: &str| find(&entries, &format!("_OldRecords/Folder_10/{n}"));
        let e = get("MOVIE.MP4");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap(), movie);
        assert_eq!(get("NEXT.MP4").health, FileHealth::Intact);
        // Deleted ones have no links: this one's run goes over the movie's.
        assert_eq!(get("_ONE.MP4").health, FileHealth::PartialOrCorrupted);
        assert_eq!(get("_LAST.MP4").health, FileHealth::Intact);
    }

    #[test]
    fn fat32_files_that_run_into_another_are_not_called_intact() {
        // No links left: the movie is read as one run, over NEXT.MP4's start.
        let (mut img, _) = fat32_then_exfat();
        img[2 * 512..10 * 512].fill(0);
        let (_, entries) = run(img, FileSystemKind::ExFat);
        let get = |n: &str| find(&entries, &format!("_OldRecords/Folder_10/{n}"));
        assert_eq!(get("MOVIE.MP4").health, FileHealth::PartialOrCorrupted);
        assert_eq!(get("NEXT.MP4").health, FileHealth::Intact);
    }

    /// `formatted_fat32` with a video in two pieces and no links to them: listed
    /// in the root folder, deleted, and in the old folder.
    fn fat32_with_video() -> (Vec<u8>, Vec<u8>) {
        let mut img = formatted_fat32();
        let video = crate::core::stitch::tests::video(9, 400, true, false);
        for (piece, c) in video.chunks(CL).zip((200..230).chain(400..)) {
            let at = DATA + (c - 2) * CL;
            img[at..at + piece.len()].copy_from_slice(piece);
        }
        let size = video.len() as u32;
        put(&mut img, 2, 0, &sfn(b"\xE5ILM    MP4", 0x20, 200, size));
        put(&mut img, 60, 1, &sfn(b"FILM    MP4", 0x20, 200, size));
        (img, video)
    }

    #[test]
    fn fat32_videos_without_links_are_put_back_together() {
        let (img, video) = fat32_with_video();
        let (dev, entries) = run(img, FileSystemKind::Fat32);
        let e = find(&entries, "_OldRecords/Folder_10/FILM.MP4");
        assert_eq!(e.health, FileHealth::Intact);
        assert!(read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap() == video);

        let (entries, _) = scan_fat32(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let e = entries.iter().find(|e| e.ext == "mp4").unwrap();
        assert_eq!(e.health, FileHealth::Intact);
        assert!(read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap() == video);
    }

    #[test]
    fn fat32_videos_with_a_lost_piece_are_not_called_intact() {
        let (mut img, _) = fat32_with_video();
        img[DATA + 398 * CL..].fill(0);
        let (dev, entries) = run(img, FileSystemKind::Fat32);
        let e = find(&entries, "_OldRecords/Folder_10/FILM.MP4");
        assert_eq!(e.health, FileHealth::PartialOrCorrupted);
        let (entries, _) = scan_fat32(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let e = entries.iter().find(|e| e.ext == "mp4").unwrap();
        assert_eq!(e.health, FileHealth::PartialOrCorrupted);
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

    /// `set`, marked as stored in pieces that the FAT links.
    fn linked(name: &str, attrs: u16, first: u32, len: u64) -> Vec<u8> {
        let mut b = set(name, attrs, first, len, true);
        b[33] = 0x01;
        let mut sum = 0u16;
        for (i, &x) in b.iter().enumerate() {
            if i != 2 && i != 3 {
                sum = sum.rotate_right(1).wrapping_add(u16::from(x));
            }
        }
        b[2..4].copy_from_slice(&sum.to_le_bytes());
        b
    }

    fn link(img: &mut [u8], fat: usize, chain: &[u32]) {
        for (i, &c) in chain.iter().enumerate() {
            let next = chain.get(i + 1).copied().unwrap_or(0xFFFF_FFFF);
            let at = fat + c as usize * 4;
            img[at..at + 4].copy_from_slice(&next.to_le_bytes());
        }
    }

    const FAT_START: [u8; 8] = [0xF8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

    /// `formatted_exfat` with "movie.mp4" in clusters 40, 41, 60 and 50, whose
    /// links are in the FAT at byte `fat`.
    fn formatted_exfat_with_movie(fat: usize) -> (Vec<u8>, Vec<u8>) {
        let mut img = formatted_exfat();
        img[fat..fat + 8].copy_from_slice(&FAT_START);
        at_cluster(&mut img, 20, 6, &linked("movie.mp4", 0x20, 40, 1800));
        link(&mut img, fat, &[40, 41, 60, 50]);
        let mut movie = Vec::new();
        for (i, c) in [40usize, 41, 60, 50].into_iter().enumerate() {
            let mut piece = vec![i as u8 + 1; 512];
            if i == 0 {
                piece[..12].copy_from_slice(b"\0\0\0\x18ftypmp42");
            }
            at_cluster(&mut img, c, 0, &piece);
            movie.extend(piece);
        }
        movie.truncate(1800);
        (img, movie)
    }

    #[test]
    fn exfat_files_in_pieces_follow_the_old_fat() {
        let (img, movie) = formatted_exfat_with_movie(4 * 512);
        let (dev, entries) = run(img, FileSystemKind::ExFat);
        let e = find(&entries, "_OldRecords/Folder_20/movie.mp4");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap(), movie);
    }

    #[test]
    fn the_old_exfat_fat_is_found_beside_a_new_one() {
        // Another cluster size puts the new FAT elsewhere: here the current one
        // is at sector 4 and has no links, the old one starts at sector 8.
        let (mut img, movie) = formatted_exfat_with_movie(8 * 512);
        img[4 * 512..4 * 512 + 8].copy_from_slice(&FAT_START);
        let (dev, entries) = run(img, FileSystemKind::ExFat);
        let e = find(&entries, "_OldRecords/Folder_20/movie.mp4");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap(), movie);
    }

    #[test]
    fn exfat_files_in_pieces_with_lost_links_are_not_called_intact() {
        // The FAT was wiped: where the later pieces are isn't known.
        let (mut img, _) = formatted_exfat_with_movie(4 * 512);
        img[4 * 512 + 40 * 4..4 * 512 + 61 * 4].fill(0);
        let (_, entries) = run(img, FileSystemKind::ExFat);
        let e = find(&entries, "_OldRecords/Folder_20/movie.mp4");
        assert_eq!(e.health, FileHealth::PartialOrCorrupted);

        // A new file took cluster 60, and its link with it.
        let (mut img, _) = formatted_exfat_with_movie(4 * 512);
        link(&mut img, 4 * 512, &[60]);
        img[HEAP + 512 + 58 / 8] |= 1 << (58 % 8);
        let (_, entries) = run(img, FileSystemKind::ExFat);
        let e = find(&entries, "_OldRecords/Folder_20/movie.mp4");
        assert_eq!(e.health, FileHealth::Overwritten);
    }

    /// Changes an entry set made by `set` and takes its checksum again.
    fn changed(mut b: Vec<u8>, change: impl Fn(&mut [u8])) -> Vec<u8> {
        let deleted = b[0] & 0x80 == 0;
        b.chunks_mut(32).for_each(|e| e[0] |= 0x80);
        change(&mut b);
        let mut sum = 0u16;
        for (i, &x) in b.iter().enumerate() {
            if i != 2 && i != 3 {
                sum = sum.rotate_right(1).wrapping_add(u16::from(x));
            }
        }
        b[2..4].copy_from_slice(&sum.to_le_bytes());
        if deleted {
            b.chunks_mut(32).for_each(|e| e[0] &= 0x7F);
        }
        b
    }

    #[test]
    fn exfat_files_written_over_before_the_format_are_not_called_intact() {
        // "gone.mp4" was deleted, and "kept.mp4" took part of its space, all
        // before the format: nothing of that is in the new bitmap.
        let movie = b"\0\0\0\x18ftypmp42";
        let gone = set("gone.mp4", 0x20, 40, 2048, false);
        let mut img = formatted_exfat();
        at_cluster(&mut img, 20, 6, &gone);
        // Its name before it was renamed: the same file, no conflict.
        at_cluster(&mut img, 20, 9, &set("tmp.mp4", 0x20, 40, 2048, false));
        at_cluster(&mut img, 40, 0, movie);
        let (_, entries) = run(img.clone(), FileSystemKind::ExFat);
        let e = find(&entries, "_OldRecords/Folder_20/gone.mp4");
        assert_eq!(e.health, FileHealth::Intact);

        at_cluster(&mut img, 20, 12, &set("kept.mp4", 0x20, 42, 512, true));
        at_cluster(&mut img, 42, 0, movie);
        let (_, entries) = run(img, FileSystemKind::ExFat);
        for (name, health) in [
            ("gone.mp4", FileHealth::PartialOrCorrupted),
            ("tmp.mp4", FileHealth::PartialOrCorrupted),
            ("kept.mp4", FileHealth::Intact),
        ] {
            let e = find(&entries, &format!("_OldRecords/Folder_20/{name}"));
            assert_eq!(e.health, health, "{name}");
        }
    }

    #[test]
    fn exfat_files_with_nonsense_sizes_are_not_called_intact() {
        for len in [u64::MAX, u64::MAX - 700, 1 << 62] {
            for contiguous in [3u8, 1] {
                let mut img = formatted_exfat();
                let odd = changed(set("odd.bin", 0x20, 40, len, false), |b| b[33] = contiguous);
                at_cluster(&mut img, 20, 6, &odd);
                at_cluster(&mut img, 40, 0, b"data");
                let (_, entries) = run(img, FileSystemKind::ExFat);
                let e = find(&entries, "_OldRecords/Folder_20/odd.bin");
                assert_ne!(e.health, FileHealth::Intact);
            }
        }
    }

    #[test]
    fn exfat_files_of_one_size_in_one_place_are_told_apart_by_when_they_were_made() {
        let made = |name, live, ts: u32, zone: u8| {
            changed(set(name, 0x20, 40, 1024, live), move |b: &mut [u8]| {
                b[8..12].copy_from_slice(&ts.to_le_bytes());
                b[22] = zone;
            })
        };
        let mut img = formatted_exfat();
        // 10:00 in UTC+3 is earlier than 08:00 in UTC.
        at_cluster(
            &mut img,
            20,
            6,
            &made("old.bin", false, 0x5A21_5000, 0x80 | 12),
        );
        at_cluster(&mut img, 20, 9, &made("new.bin", false, 0x5A21_4000, 0x80));
        at_cluster(&mut img, 40, 0, &[b'x'; 512]);
        let (_, entries) = run(img, FileSystemKind::ExFat);
        let health = |n: &str| find(&entries, &format!("_OldRecords/Folder_20/{n}")).health;
        assert_eq!(health("old.bin"), FileHealth::PartialOrCorrupted);
        assert_eq!(health("new.bin"), FileHealth::Intact);
    }

    #[test]
    fn exfat_folders_in_front_of_the_root_are_not_old_ones() {
        // The root at cluster 5, and a live folder of its own at cluster 4.
        let mut img = formatted_exfat();
        img[96..100].copy_from_slice(&5u32.to_le_bytes());
        link(&mut img, 4 * 512, &[5]);
        let root = img[HEAP..HEAP + 512].to_vec();
        at_cluster(&mut img, 5, 0, &root);
        img[HEAP..HEAP + 512].fill(0);
        at_cluster(&mut img, 5, 1, &set("Live", 0x10, 4, 512, true));
        at_cluster(&mut img, 4, 0, &set("mine.txt", 0x20, 50, 5, true));
        img[HEAP + 512] = 0b1110;
        let (_, entries) = run(img, FileSystemKind::ExFat);
        assert!(entries.iter().all(|e| !e.rel_path.contains("mine.txt")));
    }

    #[test]
    fn of_two_deleted_exfat_files_in_one_place_the_later_one_is_whole() {
        let created = |b, ts: u32| {
            changed(b, move |b: &mut [u8]| {
                b[8..12].copy_from_slice(&ts.to_le_bytes())
            })
        };
        let early = set("early.txt", 0x20, 40, 1024, false);
        let late = set("late.txt", 0x20, 41, 1024, false);
        for (late_ts, late_health) in [
            (0x5A22_0000, FileHealth::Intact),
            // At the same moment: either may be the damaged one.
            (0x5A21_0000, FileHealth::PartialOrCorrupted),
        ] {
            let mut img = formatted_exfat();
            at_cluster(&mut img, 20, 6, &created(early.clone(), 0x5A21_0000));
            at_cluster(&mut img, 20, 9, &created(late.clone(), late_ts));
            for c in 40..43 {
                at_cluster(&mut img, c, 0, &[b'x'; 512]);
            }
            let (_, entries) = run(img, FileSystemKind::ExFat);
            let health = |n: &str| find(&entries, &format!("_OldRecords/Folder_20/{n}")).health;
            assert_eq!(health("early.txt"), FileHealth::PartialOrCorrupted);
            assert_eq!(health("late.txt"), late_health);
        }
    }

    #[test]
    fn exfat_files_never_written_to_the_end_are_not_called_intact() {
        let half = changed(set("half.mp4", 0x20, 40, 2048, true), |b| {
            b[40..48].copy_from_slice(&600u64.to_le_bytes())
        });
        let mut img = formatted_exfat();
        at_cluster(&mut img, 20, 6, &half);
        at_cluster(&mut img, 40, 0, b"\0\0\0\x18ftypmp42");
        let (_, entries) = run(img, FileSystemKind::ExFat);
        let e = find(&entries, "_OldRecords/Folder_20/half.mp4");
        assert_eq!(e.health, FileHealth::PartialOrCorrupted);
    }

    #[test]
    fn exfat_folders_in_pieces_keep_their_files_and_the_one_across_the_gap() {
        let mut img = formatted_exfat();
        let fat = 4 * 512;
        img[fat..fat + 8].copy_from_slice(&FAT_START);
        at_cluster(&mut img, 20, 6, &linked("Many", 0x10, 100, 1024));
        link(&mut img, fat, &[100, 120]);
        // Five sets of three entries, and one that starts in the last entry of
        // cluster 100 and goes on in cluster 120.
        for i in 0..5 {
            let s = set(&format!("n{i}.txt"), 0x20, 130, 5, true);
            at_cluster(&mut img, 100, i * 3, &s);
        }
        let s = set("across.txt", 0x20, 131, 5, true);
        at_cluster(&mut img, 100, 15, &s[..32]);
        at_cluster(&mut img, 120, 0, &s[32..]);
        at_cluster(&mut img, 120, 2, &set("last.txt", 0x20, 132, 5, true));
        at_cluster(&mut img, 131, 0, b"hello");
        let (dev, entries) = run(img, FileSystemKind::ExFat);
        find(&entries, "_OldRecords/Folder_20/Many/n4.txt");
        find(&entries, "_OldRecords/Folder_20/Many/last.txt");
        let across = find(&entries, "_OldRecords/Folder_20/Many/across.txt");
        assert_eq!(
            read_entry_bytes(dev.as_ref(), across, 16).unwrap(),
            b"hello"
        );
    }

    #[test]
    fn exfat_sets_in_the_slack_of_the_new_tables_come_back() {
        // The new bitmap (cluster 3) only fills the start of its cluster, and
        // the root folder comes after it.
        let mut img = formatted_exfat();
        img.copy_within(HEAP..HEAP + 512, HEAP + 2 * 512);
        img[HEAP..HEAP + 512].fill(0);
        img[96..100].copy_from_slice(&4u32.to_le_bytes());
        img[HEAP + 512] = 0x07;
        link(&mut img, 4 * 512, &[4]);
        at_cluster(&mut img, 3, 8, &set("c.jpg", 0x20, 30, 100, true));
        let (_, entries) = run(img, FileSystemKind::ExFat);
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
