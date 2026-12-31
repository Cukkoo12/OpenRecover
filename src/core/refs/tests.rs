//! A small ReFS 3.x volume built byte by byte: 4 KiB clusters, containers of
//! 64 clusters, one current and several old folder pages.

use super::*;
use crate::core::recover::read_entry_bytes;

const CLUSTER: usize = 4096;
const PER_CONTAINER: u64 = 64;
const CLUSTERS: usize = 512;
/// Container id → first cluster, so virtual and real numbers differ.
const CONTAINERS: [(u64, u64); 3] = [(2, 0), (3, 192), (4, 64)];

struct Mem(Vec<u8>);

impl BlockDevice for Mem {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let start = (offset as usize).min(self.0.len());
        let end = (start + len).min(self.0.len());
        Ok(self.0[start..end].to_vec())
    }
    fn total_size(&self) -> u64 {
        self.0.len() as u64
    }
    fn sector_size(&self) -> u32 {
        512
    }
}

fn put(b: &mut [u8], at: usize, bytes: &[u8]) {
    b[at..at + bytes.len()].copy_from_slice(bytes);
}
fn put16(b: &mut [u8], at: usize, v: u16) {
    put(b, at, &v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    put(b, at, &v.to_le_bytes());
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    put(b, at, &v.to_le_bytes());
}

/// The virtual block number of a real cluster.
fn virt(cluster: u64) -> u64 {
    let (id, start) = CONTAINERS
        .iter()
        .find(|(_, s)| (*s..s + PER_CONTAINER).contains(&cluster))
        .unwrap();
    (id << 7) + (cluster - start)
}

fn blocks(first: u64, virtual_blocks: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for c in first..first + 4 {
        let n = if virtual_blocks { virt(c) } else { c };
        out.extend_from_slice(&n.to_le_bytes());
    }
    out
}

/// A tree node: `lead` bytes starting with the header offset, then the node
/// header, the records and their offsets.
fn node_bytes(lead: &[u8], flags: u8, records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = lead.to_vec();
    let header = out.len();
    put32(&mut out, 0, header as u32);
    out.resize(header + 32, 0);
    let mut offsets = Vec::new();
    for r in records {
        offsets.push((out.len() - header) as u32);
        out.extend_from_slice(r);
    }
    let table = (out.len() - header) as u32;
    for o in offsets {
        out.extend_from_slice(&(o | 0xFFFF_0000).to_le_bytes());
    }
    out[header + 13] = flags;
    put32(&mut out, header + 16, table);
    put32(&mut out, header + 20, records.len() as u32);
    out
}

fn record(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = vec![0; 16];
    let size = (16 + key.len() + value.len()) as u32;
    put32(&mut out, 0, size);
    put16(&mut out, 4, 16);
    put16(&mut out, 6, key.len() as u16);
    put16(&mut out, 10, (16 + key.len()) as u16);
    put16(&mut out, 12, value.len() as u16);
    out.extend_from_slice(key);
    out.extend_from_slice(value);
    out
}

fn page(img: &mut [u8], cluster: u64, table: u64, clock: u64, records: &[Vec<u8>]) {
    let at = cluster as usize * CLUSTER;
    let mut p = vec![0u8; PAGE_HEADER];
    put(&mut p, 0, b"MSB+");
    put64(&mut p, 24, clock);
    put64(&mut p, 72, table);
    p.extend(node_bytes(&[0; 4], 2, records));
    assert!(p.len() <= 4 * CLUSTER);
    put(img, at, &p);
}

fn entry_key(kind: u16, name: &str) -> Vec<u8> {
    let mut k = vec![0x30, 0];
    k.extend_from_slice(&kind.to_le_bytes());
    k.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    k
}

fn folder(name: &str, id: u64) -> Vec<u8> {
    let mut v = vec![0; 72];
    put64(&mut v, 8, id);
    record(&entry_key(2, name), &v)
}

enum Body<'a> {
    Small(&'a [u8]),
    /// `(first real cluster, clusters)` and the size.
    Runs(&'a [(u64, u32)], u64),
}

fn file(name: &str, created: u64, body: Body) -> Vec<u8> {
    let mut lead = vec![0u8; 168];
    put64(&mut lead, 40, created);
    put64(&mut lead, 48, 133_000_000_000_000_000);
    let mut key = vec![0u8; 16];
    put16(&mut key, 12, 0x80);
    let value = match body {
        Body::Small(bytes) => {
            put32(&mut key, 8, 0x8000_0001);
            put64(&mut lead, 88, bytes.len() as u64);
            let mut a = vec![0u8; 60];
            put32(&mut a, 8, 12);
            put32(&mut a, 12, 48);
            put64(&mut a, 32, bytes.len() as u64);
            a.extend_from_slice(bytes);
            a
        }
        Body::Runs(runs, size) => {
            put32(&mut key, 8, 0x8000_0002);
            put64(&mut lead, 88, size);
            let mut vcn = 0u64;
            let raw: Vec<Vec<u8>> = runs
                .iter()
                .map(|&(cluster, count)| {
                    let mut r = vec![0u8; 24];
                    put64(&mut r, 0, virt(cluster));
                    put64(&mut r, 12, vcn);
                    put32(&mut r, 20, count);
                    vcn += u64::from(count);
                    r
                })
                .collect();
            let mut data_lead = vec![0u8; 136];
            put64(&mut data_lead, 56, size);
            node_bytes(&data_lead, 0x0E, &raw)
        }
    };
    let attributes = node_bytes(&lead, 2, &[record(&key, &value)]);
    record(&entry_key(1, name), &attributes)
}

fn volume() -> Vec<u8> {
    volume_with_rows(160)
}

/// The volume with container rows of `row` bytes.
fn volume_with_rows(row: usize) -> Vec<u8> {
    let mut img = vec![0u8; CLUSTERS * CLUSTER];
    put(&mut img, 3, b"ReFS\0\0\0\0");
    put(&mut img, 16, b"FSRS");
    put64(&mut img, 24, (CLUSTERS * 8) as u64);
    put32(&mut img, 32, 512);
    put32(&mut img, 36, 8);
    img[40] = 3;
    img[41] = 14;
    put64(&mut img, 64, PER_CONTAINER * CLUSTER as u64);

    // Superblock → one checkpoint.
    let sb = 30 * CLUSTER;
    put(&mut img, sb, b"SUPB");
    put32(&mut img, sb + PAGE_HEADER + 32, 0xC0);
    put32(&mut img, sb + PAGE_HEADER + 36, 1);
    put64(&mut img, sb + 0xC0, 34);

    // Checkpoint: nine trees, their references from 0x110 on.
    let chk = 34 * CLUSTER;
    put(&mut img, chk, b"CHKP");
    put32(&mut img, chk + 0x90, 9);
    put32(&mut img, chk + 0x94, 0xA8);
    for i in 0..9 {
        let at = 0x110 + i * 48;
        put32(&mut img, chk + 0xA8 + i * 4, at as u32);
        // Object table at 40, container table at 44 (real numbers).
        let refs = match i {
            0 | 5 => blocks(40, true),
            _ => blocks(44, false),
        };
        put(&mut img, chk + at, &refs);
    }

    let containers: Vec<Vec<u8>> = CONTAINERS
        .iter()
        .map(|&(id, start)| {
            let mut v = vec![0u8; row];
            put64(&mut v, 0, id);
            put64(&mut v, row - 16, start);
            put64(&mut v, row - 8, PER_CONTAINER);
            record(&v[..16], &v)
        })
        .collect();
    page(&mut img, 44, 0xB, 1, &containers);

    let object = |id: u64, cluster: u64| {
        let mut k = vec![0u8; 16];
        put64(&mut k, 8, id);
        let mut v = vec![0u8; 80];
        put(&mut v, 32, &blocks(cluster, true));
        record(&k, &v)
    };
    page(&mut img, 40, 2, 9, &[object(ROOT, 48), object(0x701, 52)]);

    // Data: live "big.bin" at 100..102, deleted files elsewhere.
    put(&mut img, 100 * CLUSTER, &[b'L'; 2 * CLUSTER]);
    put(&mut img, 200 * CLUSTER, &[b'D'; CLUSTER]);
    put(&mut img, 70 * CLUSTER, &[b'E'; CLUSTER]);

    // Current folders.
    page(
        &mut img,
        48,
        ROOT,
        9,
        &[
            folder("docs", 0x701),
            file("keep.txt", 1, Body::Small(b"kept")),
        ],
    );
    page(
        &mut img,
        52,
        0x701,
        9,
        &[file("big.bin", 2, Body::Runs(&[(100, 2)], 6000))],
    );

    // Older copies.
    page(
        &mut img,
        56,
        ROOT,
        5,
        &[
            folder("docs", 0x701),
            folder("gone", 0x702),
            file("keep.txt", 1, Body::Small(b"kept before")),
            file("note.txt", 3, Body::Small(b"deleted note")),
        ],
    );
    page(
        &mut img,
        60,
        0x701,
        4,
        &[
            // Two pieces, out of order on the disk.
            file("split.bin", 4, Body::Runs(&[(200, 1), (70, 1)], 8192)),
            file("reused.bin", 5, Body::Runs(&[(100, 1)], 4096)),
            file("old name.bin", 2, Body::Runs(&[(100, 2)], 6000)),
        ],
    );
    page(
        &mut img,
        128,
        0x702,
        3,
        &[file("inside.txt", 6, Body::Small(b"in a deleted folder"))],
    );
    // Deep inside a container with no metadata at its start.
    page(
        &mut img,
        296,
        0x703,
        2,
        &[file("far.txt", 7, Body::Small(b"far away"))],
    );
    img
}

fn run(include_existing: bool, whole: bool) -> (Arc<dyn BlockDevice>, Vec<RecoveredEntry>) {
    let dev: Arc<dyn BlockDevice> = Arc::new(Mem(volume()));
    let (entries, _) = scan_refs(
        &dev,
        include_existing,
        whole,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    (dev, entries)
}

fn find<'a>(entries: &'a [RecoveredEntry], path: &str) -> &'a RecoveredEntry {
    entries
        .iter()
        .find(|e| e.rel_path == path)
        .unwrap_or_else(|| panic!("{path} is missing"))
}

fn bytes(dev: &Arc<dyn BlockDevice>, e: &RecoveredEntry) -> Vec<u8> {
    read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap()
}

#[test]
fn deleted_files_come_back_from_old_folder_pages() {
    let (dev, entries) = run(false, true);
    let note = find(&entries, "note.txt");
    assert_eq!(note.health, FileHealth::Resident);
    assert_eq!(bytes(&dev, note), b"deleted note");

    let split = find(&entries, "docs/split.bin");
    assert_eq!(split.health, FileHealth::Intact);
    let mut want = vec![b'D'; CLUSTER];
    want.extend([b'E'; CLUSTER]);
    assert_eq!(bytes(&dev, split), want);

    // Its cluster now holds a current file.
    assert_eq!(
        find(&entries, "docs/reused.bin").health,
        FileHealth::Overwritten
    );
    // The deleted folder's name comes from the old root.
    let inside = find(&entries, "gone/inside.txt");
    assert_eq!(bytes(&dev, inside), b"in a deleted folder");

    // Not the current files, their older copies or their old names.
    let mut names: Vec<&str> = entries.iter().map(|e| e.rel_path.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "Folder_703/far.txt",
            "docs/reused.bin",
            "docs/split.bin",
            "gone/inside.txt",
            "note.txt"
        ]
    );
}

#[test]
fn the_quick_scan_reads_the_metadata_areas() {
    // Regression: the deleted folder's page lies in a container no current
    // page is in, and was skipped. A page far from a container's start is
    // left to the whole-volume search.
    let (_, entries) = run(false, false);
    assert!(entries.iter().any(|e| e.rel_path == "note.txt"));
    assert!(entries.iter().any(|e| e.rel_path == "gone/inside.txt"));
    assert!(!entries.iter().any(|e| e.rel_path.ends_with("far.txt")));
}

#[test]
fn longer_container_rows_are_read_from_their_end() {
    // Regression: with 64 KiB clusters a row has 224 bytes, and reading the
    // start at a fixed place gave wrong addresses for everything.
    let dev: Arc<dyn BlockDevice> = Arc::new(Mem(volume_with_rows(224)));
    let (entries, _) = scan_refs(&dev, false, true, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(
        bytes(&dev, find(&entries, "gone/inside.txt")),
        b"in a deleted folder"
    );
}

#[test]
fn current_files_are_listed_when_asked() {
    let (dev, entries) = run(true, true);
    assert_eq!(entries.len(), 7);
    let big = find(&entries, "docs/big.bin");
    assert_eq!(big.health, FileHealth::Existing);
    assert_eq!(bytes(&dev, big), vec![b'L'; 6000]);
    assert_eq!(bytes(&dev, find(&entries, "keep.txt")), b"kept");
}

#[test]
fn a_damaged_volume_is_an_error_not_a_crash() {
    let scan = |img: Vec<u8>| {
        let dev: Arc<dyn BlockDevice> = Arc::new(Mem(img));
        scan_refs(&dev, true, true, &AtomicBool::new(false), &mut |_| {})
    };
    let mut img = volume();
    img[30 * CLUSTER] = 0;
    assert!(scan(img).is_err());

    // Garbage in every folder page: nothing comes back, nothing panics.
    for seed in 1..40u32 {
        let mut img = volume();
        let mut x = seed;
        for byte in &mut img[48 * CLUSTER..136 * CLUSTER] {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if x >> 24 < 3 {
                *byte = (x >> 8) as u8;
            }
        }
        let _ = scan(img);
    }
}

#[test]
fn runs_that_make_no_sense_are_not_read() {
    let dev = Mem(volume());
    let (mut vol, _) = open(&dev).unwrap();
    let c = CLUSTER as u64;
    let runs = |list: &[(u64, u64, u64)], clusters: u64| match disk_runs(
        &vol,
        list.to_vec(),
        clusters * c,
    ) {
        Some(Data::Runs(r)) => Some(r),
        _ => None,
    };
    // A hole in the middle and one at the end.
    let two = [(0, virt(70), 1), (2, virt(200), 1)];
    let hole = |n| (None, n);
    assert_eq!(
        runs(&two, 5),
        Some(vec![(Some(70), 1), hole(1), (Some(200), 1), hole(2)])
    );
    // More is reserved than the file takes.
    assert_eq!(runs(&[(0, virt(70), 8)], 2), Some(vec![(Some(70), 2)]));
    // The same cluster of the file twice, in two places.
    assert_eq!(runs(&[(0, virt(70), 3), (1, virt(200), 4)], 5), None);

    // Out of the volume, by its size or by the container table.
    vol.clusters = 71;
    assert!(disk_runs(&vol, vec![(0, virt(70), 2)], 2 * c).is_none());
    vol.containers.insert(4, u64::MAX - 1);
    assert!(disk_runs(&vol, vec![(0, virt(70), 1)], c).is_none());
}

#[test]
fn a_run_list_that_holds_itself_ends() {
    let mut img = volume();
    // A branch page whose 40 records all point back at it.
    let branch = node_bytes(&[0; 4], 3, &vec![record(&[0; 16], &blocks(104, true)); 40]);
    let at = 104 * CLUSTER;
    put(&mut img, at, b"MSB+");
    put(&mut img, at + PAGE_HEADER, &branch);
    let dev = Mem(img);
    let (vol, _) = open(&dev).unwrap();
    let mut out = Vec::new();
    assert!(!run_list(&vol, &branch, 0, &mut Vec::new(), &mut out));
    assert!(out.is_empty());
}

#[test]
fn shared_clusters_and_folders_inside_each_other_are_handled() {
    let mut live = Live::default();
    // A long run and, inside it, a short one of another file.
    for (start, n) in [(100, 50), (110, 2), (300, 1), (301, 1)] {
        live.data.insert(start, n);
    }
    live.join_runs();
    assert!(live.uses(140, 1));
    assert!(live.uses(90, 11));
    assert!(!live.uses(150, 100));
    assert_eq!(live.data.len(), 2);

    let dev = Mem(volume());
    let (vol, _) = open(&dev).unwrap();
    let mut old = Old::default();
    // The newest page says how a folder is called, whichever is read first.
    let page_of = |parent: u64, clock: u64, rec: Vec<u8>| {
        let mut img = vec![0; 4 * CLUSTER];
        page(&mut img, 0, parent, clock, &[rec]);
        img
    };
    old.feed(&vol, &live, &page_of(0x801, 7, folder("new", 0x800)));
    old.feed(&vol, &live, &page_of(0x801, 3, folder("older", 0x800)));
    old.feed(&vol, &live, &page_of(0x800, 5, folder("b", 0x801)));
    assert_eq!(folder_path(0x800, &live, &old), "b/new");
}
