use super::*;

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

fn seal(b: &mut [u8]) {
    let c = fletcher64(b);
    b[0..8].copy_from_slice(&c.to_le_bytes());
}

fn header(b: &mut [u8], oid: u64, xid: u64, kind: u32, sub: u32) {
    b[8..16].copy_from_slice(&oid.to_le_bytes());
    b[16..24].copy_from_slice(&xid.to_le_bytes());
    b[24..28].copy_from_slice(&kind.to_le_bytes());
    b[28..32].copy_from_slice(&sub.to_le_bytes());
}

/// A leaf node; `fixed` trees (object maps) use 16-byte keys and values.
fn leaf(mut kvs: Vec<(Vec<u8>, Vec<u8>)>, oid: u64, xid: u64, root: bool, sub: u32) -> Vec<u8> {
    let fixed = sub == 0xb;
    kvs.sort();
    let mut b = vec![0u8; BS];
    let kind = if root { OBJ_BTREE } else { OBJ_BTREE_NODE } | if fixed { OBJ_PHYSICAL } else { 0 };
    header(&mut b, oid, xid, kind, sub);
    let entry = if fixed { 4 } else { 8 };
    let tlen = entry * kvs.len();
    let flags =
        BTNODE_LEAF | if root { BTNODE_ROOT } else { 0 } | if fixed { BTNODE_FIXED } else { 0 };
    b[32..34].copy_from_slice(&flags.to_le_bytes());
    b[36..40].copy_from_slice(&(kvs.len() as u32).to_le_bytes());
    b[42..44].copy_from_slice(&(tlen as u16).to_le_bytes());
    let ks = 56 + tlen;
    let ve = BS - if root { 40 } else { 0 };
    let (mut kp, mut vp) = (0usize, 0usize);
    for (i, (k, v)) in kvs.iter().enumerate() {
        vp += v.len();
        let e = 56 + entry * i;
        b[e..e + 2].copy_from_slice(&(kp as u16).to_le_bytes());
        if fixed {
            b[e + 2..e + 4].copy_from_slice(&(vp as u16).to_le_bytes());
        } else {
            b[e + 2..e + 4].copy_from_slice(&(k.len() as u16).to_le_bytes());
            b[e + 4..e + 6].copy_from_slice(&(vp as u16).to_le_bytes());
            b[e + 6..e + 8].copy_from_slice(&(v.len() as u16).to_le_bytes());
        }
        b[ks + kp..ks + kp + k.len()].copy_from_slice(k);
        b[ve - vp..ve - vp + v.len()].copy_from_slice(v);
        kp += k.len();
    }
    seal(&mut b);
    b
}

fn omap_entry(oid: u64, xid: u64, at: u64) -> (Vec<u8>, Vec<u8>) {
    let mut k = oid.to_le_bytes().to_vec();
    k.extend(xid.to_le_bytes());
    let mut v = vec![0u8; 8];
    v.extend(at.to_le_bytes());
    (k, v)
}

fn inode(ino: u64, parent: u64, name: &str, size: u64, dir: bool) -> (Vec<u8>, Vec<u8>) {
    let mut v = vec![0u8; 92];
    v[0..8].copy_from_slice(&parent.to_le_bytes());
    v[8..16].copy_from_slice(&ino.to_le_bytes());
    v[24..32].copy_from_slice(&(1_700_000_000u64 * 1_000_000_000).to_le_bytes());
    let mode: u16 = if dir { 0o040755 } else { 0o100644 };
    v[80..82].copy_from_slice(&mode.to_le_bytes());
    let mut nm = name.as_bytes().to_vec();
    nm.push(0);
    let mut ds = size.to_le_bytes().to_vec();
    ds.extend([0u8; 32]);
    let pad = |b: &[u8]| {
        let mut b = b.to_vec();
        b.resize(b.len().next_multiple_of(8), 0);
        b
    };
    let data = [pad(&nm), pad(&ds)].concat();
    v.extend(2u16.to_le_bytes());
    v.extend((data.len() as u16).to_le_bytes());
    v.extend([XF_NAME, 2]);
    v.extend((nm.len() as u16).to_le_bytes());
    v.extend([XF_DSTREAM, 0x20]);
    v.extend((ds.len() as u16).to_le_bytes());
    v.extend(data);
    ((ino | TYPE_INODE << 60).to_le_bytes().to_vec(), v)
}

fn drec(parent: u64, name: &str, ino: u64) -> (Vec<u8>, Vec<u8>) {
    let mut k = (parent | TYPE_DIR_REC << 60).to_le_bytes().to_vec();
    k.extend(((name.len() as u32 + 1) | 0x1234 << 10).to_le_bytes());
    k.extend(name.as_bytes());
    k.push(0);
    let mut v = ino.to_le_bytes().to_vec();
    v.extend([0u8; 8]);
    v.extend(8u16.to_le_bytes());
    (k, v)
}

fn extent(ino: u64, phys: u64, len: u64) -> (Vec<u8>, Vec<u8>) {
    let mut k = (ino | TYPE_FILE_EXTENT << 60).to_le_bytes().to_vec();
    k.extend(0u64.to_le_bytes());
    let mut v = len.to_le_bytes().to_vec();
    v.extend(phys.to_le_bytes());
    v.extend(0u64.to_le_bytes());
    (k, v)
}

/// A container with one volume, as of transaction 5; its tree holds
/// `live`. Blocks: 0 superblock, 1..=2 checkpoint area, 10 container object
/// map + 11 its tree, 12 volume, 13 volume object map + 14 its tree, 15 the
/// tree's root, data from 40. Block 30 and up are free.
fn container(live: Vec<(Vec<u8>, Vec<u8>)>) -> Vec<u8> {
    let blocks = 64usize;
    let mut img = vec![0u8; blocks * BS];
    let mut put = |n: usize, b: &[u8]| img[n * BS..(n + 1) * BS].copy_from_slice(b);
    let mut nx = vec![0u8; BS];
    header(&mut nx, 1, 5, 0x8000_0000 | OBJ_NX_SUPERBLOCK, 0);
    nx[32..36].copy_from_slice(b"NXSB");
    nx[36..40].copy_from_slice(&(BS as u32).to_le_bytes());
    nx[40..48].copy_from_slice(&(blocks as u64).to_le_bytes());
    nx[104..108].copy_from_slice(&2u32.to_le_bytes());
    nx[112..120].copy_from_slice(&1u64.to_le_bytes());
    nx[160..168].copy_from_slice(&10u64.to_le_bytes());
    nx[184..192].copy_from_slice(&1026u64.to_le_bytes());
    seal(&mut nx);
    put(0, &nx);
    put(2, &nx);
    let omap = |tree: u64, at: u64| {
        let mut b = vec![0u8; BS];
        header(&mut b, at, 5, OBJ_PHYSICAL | 0xb, 0);
        b[48..56].copy_from_slice(&tree.to_le_bytes());
        seal(&mut b);
        b
    };
    put(10, &omap(11, 10));
    put(11, &leaf(vec![omap_entry(1026, 5, 12)], 11, 5, true, 0xb));
    let mut vsb = vec![0u8; BS];
    header(&mut vsb, 1026, 5, OBJ_FS, 0);
    vsb[32..36].copy_from_slice(b"APSB");
    vsb[128..136].copy_from_slice(&13u64.to_le_bytes());
    vsb[136..144].copy_from_slice(&1028u64.to_le_bytes());
    vsb[264..272].copy_from_slice(&FS_UNENCRYPTED.to_le_bytes());
    vsb[704..708].copy_from_slice(b"Test");
    seal(&mut vsb);
    put(12, &vsb);
    put(13, &omap(14, 13));
    put(14, &leaf(vec![omap_entry(1028, 5, 15)], 14, 5, true, 0xb));
    put(15, &leaf(live, 1028, 5, true, SUB_FSTREE));
    img
}

fn scan(img: Vec<u8>, existing: bool, whole: bool) -> (Vec<RecoveredEntry>, Vec<String>) {
    let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(img));
    let old = whole.then(|| {
        let mut o = OldNodes::new(dev.as_ref()).unwrap();
        let all = dev.read_at(0, dev.total_size() as usize).unwrap();
        o.feed(0, &all, all.len());
        o
    });
    let cancel = AtomicBool::new(false);
    scan_apfs(&dev, existing, old, &cancel, &mut |_| {}).unwrap()
}

#[test]
fn zero_block_checksum() {
    assert_eq!(fletcher64(&[0u8; 4096]), u64::MAX);
}

#[test]
fn live_files_and_deleted_ones_in_old_nodes() {
    let live = vec![
        inode(2, 1, "root", 0, true),
        inode(16, 2, "Belgeler", 0, true),
        drec(2, "Belgeler", 16),
        inode(17, 16, "rapor.txt", 5000, false),
        drec(16, "rapor.txt", 17),
        extent(17, 40, 8192),
    ];
    let mut img = container(live);
    img[40 * BS..42 * BS].fill(0xAB);
    // An old node left in free space: a file deleted from Belgeler.
    let gone = vec![
        inode(18, 16, "silinen.jpg", 4096, false),
        drec(16, "silinen.jpg", 18),
        extent(18, 44, 4096),
    ];
    img[33 * BS..34 * BS].copy_from_slice(&leaf(gone, 1040, 3, false, SUB_FSTREE));
    img[44 * BS..45 * BS].fill(0xCD);

    let (entries, _) = scan(img.clone(), true, false);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].rel_path, "Belgeler/rapor.txt");
    assert_eq!(
        (entries[0].size, entries[0].health),
        (5000, FileHealth::Existing)
    );
    let FilePayload::Extents {
        runs, unit_bytes, ..
    } = &entries[0].payload
    else {
        panic!("no extents");
    };
    assert_eq!(
        (runs.as_slice(), *unit_bytes),
        (&[(Some(40), 2)][..], BS as u64)
    );

    let (entries, warnings) = scan(img, false, true);
    assert_eq!(entries.len(), 1, "{warnings:?}");
    let e = &entries[0];
    assert_eq!(e.rel_path, "Belgeler/silinen.jpg");
    assert_eq!(e.source, EntrySource::Apfs(18));
    assert_eq!(e.modified_unix, 1_700_000_000);
    // No space map in this container: not known to be overwritten.
    assert_eq!(e.health, FileHealth::Intact);
}

#[test]
fn names_and_sizes_from_records() {
    let (k, v) = inode(30, 2, "Fotoğraf.heic", 123_456, false);
    let mut r = Records::default();
    r.add(&k, &v, 7);
    let i = &r.inodes[&30];
    assert_eq!(
        (i.name.as_deref(), i.size, i.parent),
        (Some("Fotoğraf.heic"), 123_456, 2)
    );
    let (k, _) = drec(2, "Notlar", 31);
    assert_eq!(drec_name(&k).as_deref(), Some("Notlar"));
    // An older copy does not replace a newer one.
    let (k2, v2) = inode(30, 2, "eski.heic", 1, false);
    r.add(&k2, &v2, 3);
    assert_eq!(r.inodes[&30].name.as_deref(), Some("Fotoğraf.heic"));
}

#[test]
fn damaged_nodes_are_not_read() {
    let mut b = leaf(vec![inode(5, 2, "a", 1, false)], 1, 1, false, SUB_FSTREE);
    b[100] ^= 1;
    assert!(!checksum_ok(&b));
    let mut o = OldNodes {
        bs: BS as u64,
        records: Records::default(),
        nodes: 0,
        full: false,
    };
    o.feed(0, &b, b.len());
    assert_eq!(o.nodes, 0);
}
