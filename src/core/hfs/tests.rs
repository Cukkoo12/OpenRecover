use super::*;

#[test]
fn names_are_composed_again() {
    let nfd = "Gizli O\u{308}dev c\u{327}al\u{131}s\u{327}mas\u{131}";
    assert_eq!(compose(nfd), "Gizli Ödev çalışması");
    // Two marks on one letter (Vietnamese), Hangul, and a mark with no base.
    assert_eq!(compose("e\u{323}\u{302}"), "ệ");
    assert_eq!(compose("\u{1112}\u{1161}\u{11AB}"), "한");
    assert_eq!(compose("\u{301}a"), "\u{301}a");
    assert_eq!(clean_name("a/b\u{0}c"), "a_b_c");
}

struct MemDev(Vec<u8>);

impl BlockDevice for MemDev {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let s = (offset as usize).min(self.0.len());
        let e = (s + len).min(self.0.len());
        Ok(self.0[s..e].to_vec())
    }
    fn total_size(&self) -> u64 {
        self.0.len() as u64
    }
    fn sector_size(&self) -> u32 {
        512
    }
}

const BS: usize = 4096;
const NODE: usize = 4096;

fn key(parent: u32, name: &str) -> Vec<u8> {
    let u: Vec<u16> = name.encode_utf16().collect();
    let mut k = Vec::new();
    k.extend_from_slice(&(6 + 2 * u.len() as u16).to_be_bytes());
    k.extend_from_slice(&parent.to_be_bytes());
    k.extend_from_slice(&(u.len() as u16).to_be_bytes());
    for c in u {
        k.extend_from_slice(&c.to_be_bytes());
    }
    k
}

fn folder(parent: u32, name: &str, id: u32) -> Vec<u8> {
    let mut r = key(parent, name);
    let mut d = vec![0u8; 88];
    d[0..2].copy_from_slice(&1u16.to_be_bytes());
    d[8..12].copy_from_slice(&id.to_be_bytes());
    r.extend(d);
    r
}

fn file(parent: u32, name: &str, id: u32, size: u64, runs: &[(u32, u32)]) -> Vec<u8> {
    let mut r = key(parent, name);
    let mut d = vec![0u8; 248];
    d[0..2].copy_from_slice(&2u16.to_be_bytes());
    d[8..12].copy_from_slice(&id.to_be_bytes());
    d[16..20].copy_from_slice(&(HFS_EPOCH as u32 + 1_700_000_000).to_be_bytes());
    d[88..96].copy_from_slice(&size.to_be_bytes());
    let total: u32 = runs.iter().map(|r| r.1).sum();
    d[100..104].copy_from_slice(&total.to_be_bytes());
    for (k, (s, c)) in runs.iter().enumerate() {
        d[104 + 8 * k..108 + 8 * k].copy_from_slice(&s.to_be_bytes());
        d[108 + 8 * k..112 + 8 * k].copy_from_slice(&c.to_be_bytes());
    }
    r.extend(d);
    r
}

fn node(kind: i8, height: u8, recs: &[Vec<u8>]) -> Vec<u8> {
    let mut n = vec![0u8; NODE];
    n[8] = kind as u8;
    n[9] = height;
    n[10..12].copy_from_slice(&(recs.len() as u16).to_be_bytes());
    let mut at = 14;
    let mut offs = Vec::new();
    for r in recs {
        offs.push(at);
        n[at..at + r.len()].copy_from_slice(r);
        at += r.len();
    }
    offs.push(at);
    for (i, o) in offs.iter().enumerate() {
        n[NODE - 2 * (i + 1)..NODE - 2 * i].copy_from_slice(&(*o as u16).to_be_bytes());
    }
    n
}

/// Takes record `j` out of a node the way HFS+ does: the later records move
/// down, the old end stays in the free space.
fn delete(n: &mut [u8], j: usize) {
    let count = usize::from(be16(n, 10));
    let off = |n: &[u8], i: usize| usize::from(be16(n, NODE - 2 * (i + 1)));
    let offs: Vec<usize> = (0..=count).map(|i| off(n, i)).collect();
    let gone = offs[j + 1] - offs[j];
    n.copy_within(offs[j + 1]..offs[count], offs[j]);
    let new: Vec<usize> = offs[..j]
        .iter()
        .copied()
        .chain(offs[j + 1..].iter().map(|o| o - gone))
        .collect();
    for (i, o) in new.iter().enumerate() {
        n[NODE - 2 * (i + 1)..NODE - 2 * i].copy_from_slice(&(*o as u16).to_be_bytes());
    }
    n[NODE - 2 * (count + 1)..NODE - 2 * count].fill(0);
    n[10..12].copy_from_slice(&((count - 1) as u16).to_be_bytes());
}

/// A small HFSX volume: catalog of 4 nodes at block 10 (header, one live
/// leaf, one freed leaf), data from block 20.
fn volume(live: &[Vec<u8>], freed: &[Vec<u8>], deleted_last: bool) -> Vec<u8> {
    let blocks = 64usize;
    let mut v = vec![0u8; blocks * BS];
    let vh = &mut v[1024..1536];
    vh[0..2].copy_from_slice(b"HX");
    vh[2..4].copy_from_slice(&5u16.to_be_bytes());
    vh[40..44].copy_from_slice(&(BS as u32).to_be_bytes());
    vh[44..48].copy_from_slice(&(blocks as u32).to_be_bytes());
    // allocation file: block 1; catalog: blocks 10..14
    let fork = |vh: &mut [u8], at: usize, start: u32, count: u32| {
        vh[at..at + 8].copy_from_slice(&(u64::from(count) * BS as u64).to_be_bytes());
        vh[at + 12..at + 16].copy_from_slice(&count.to_be_bytes());
        vh[at + 16..at + 20].copy_from_slice(&start.to_be_bytes());
        vh[at + 20..at + 24].copy_from_slice(&count.to_be_bytes());
    };
    fork(vh, 112, 1, 1);
    fork(vh, 272, 10, 4);
    let mut head = node(1, 0, &[vec![0u8; 106]]);
    head[14 + 10..14 + 14].copy_from_slice(&1u32.to_be_bytes()); // first leaf
    head[14 + 18..14 + 20].copy_from_slice(&(NODE as u16).to_be_bytes());
    head[14 + 22..14 + 26].copy_from_slice(&4u32.to_be_bytes());
    let mut leaf = node(-1, 1, live);
    if deleted_last {
        delete(&mut leaf, live.len() - 1);
    }
    let cat = 10 * BS;
    v[cat..cat + NODE].copy_from_slice(&head);
    v[cat + NODE..cat + 2 * NODE].copy_from_slice(&leaf);
    if !freed.is_empty() {
        v[cat + 2 * NODE..cat + 3 * NODE].copy_from_slice(&node(-1, 1, freed));
    }
    // in use: blocks 0..15 (metadata) and 20 (the live file)
    let mut used = vec![0..15usize, 20..21];
    let alloc = BS;
    for r in used.drain(..) {
        for b in r {
            v[alloc + b / 8] |= 0x80 >> (b % 8);
        }
    }
    for (b, fill) in [(20, 0xA1u8), (21, 0xB2), (22, 0xB2), (24, 0xC3), (30, 0xD4)] {
        v[b * BS..(b + 1) * BS].fill(fill);
    }
    v
}

fn scan(img: Vec<u8>, existing: bool) -> Vec<RecoveredEntry> {
    let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
    let cancel = AtomicBool::new(false);
    scan_hfs(&dev, existing, &cancel, &mut |_| {}).unwrap().0
}

fn content(img: &[u8], e: &RecoveredEntry) -> Vec<u8> {
    let FilePayload::Extents {
        runs,
        unit_bytes,
        file_size,
        ..
    } = &e.payload
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &(off, n) in runs {
        let s = (off.unwrap() * unit_bytes) as usize;
        out.extend_from_slice(&img[s..s + (n * unit_bytes) as usize]);
    }
    out.truncate(*file_size as usize);
    out
}

#[test]
fn deleted_files_are_found_in_free_space_and_free_nodes() {
    let live = [
        folder(1, "Mac", 2),
        folder(2, "Fotoğraflar", 20),
        file(20, "a.jpg", 30, 5000, &[(20, 1), (30, 1)]),
        // deleted: the last record, its old bytes stay in the free space
        file(20, "silinen.jpg", 31, 6000, &[(21, 2)]),
    ];
    // a freed node with an older copy of a deleted file
    let freed = [file(20, "eski.txt", 32, 100, &[(24, 1)])];
    let img = volume(&live, &freed, true);
    let entries = scan(img.clone(), true);
    let find = |p: &str| {
        entries
            .iter()
            .find(|e| e.rel_path == p)
            .unwrap_or_else(|| panic!("{p}"))
    };
    let a = find("Fotoğraflar/a.jpg");
    assert_eq!(a.health, FileHealth::Existing);
    let mut want = vec![0xA1; BS];
    want.extend(vec![0xD4; 5000 - BS]);
    assert!(content(&img, a) == want);
    let d = find("Fotoğraflar/silinen.jpg");
    assert_eq!(
        (d.health, d.size, d.source),
        (FileHealth::Intact, 6000, EntrySource::Hfs(31))
    );
    assert!(content(&img, d) == vec![0xB2; 6000]);
    assert!(content(&img, find("Fotoğraflar/eski.txt")) == vec![0xC3; 100]);
    // Only the deleted ones without include_existing.
    let deleted = scan(img, false);
    assert_eq!(deleted.len(), 2);
}

#[test]
fn deleted_file_on_used_blocks_is_overwritten_and_orphans_are_named() {
    let live = [folder(1, "Mac", 2), file(2, "b.bin", 40, 4096, &[(20, 1)])];
    // its folder is gone: no record, no thread
    let freed = [file(77, "kayip.bin", 41, 4096, &[(20, 1)])];
    let entries = scan(volume(&live, &freed, false), false);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].rel_path, "_Orphaned/Folder_77/kayip.bin");
    assert_eq!(entries[0].health, FileHealth::Overwritten);
}

#[test]
fn garbage_is_not_taken_for_records() {
    let mut n = vec![0u8; NODE];
    let mut x = 0x1234_5678u32;
    for b in n.iter_mut() {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *b = x as u8;
    }
    let found = (0..NODE - 300)
        .step_by(2)
        .filter(|&i| parse_record(&n[i..], 1 << 20).is_some());
    assert_eq!(found.count(), 0);
    assert!(!is_leaf_node(&n));
}

#[test]
fn without_the_allocation_map_nothing_is_called_overwritten() {
    let live = [folder(1, "Mac", 2)];
    let freed = [file(2, "a.bin", 41, 4096, &[(24, 1)])];
    let mut img = volume(&live, &freed, false);
    // The allocation file is said to lie past the end of the volume.
    img[1024 + 128..1024 + 132].copy_from_slice(&5000u32.to_be_bytes());
    let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
    let (entries, warnings) = scan_hfs(&dev, false, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].health, FileHealth::Intact);
    assert!(
        warnings.iter().any(|w| w.contains("allocation map")),
        "{warnings:?}"
    );
}
