use super::*;
use crate::core::carver::frag_test_util::*;
use std::time::Instant;

fn bx(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = (body.len() as u32 + 8).to_be_bytes().to_vec();
    b.extend_from_slice(typ);
    b.extend_from_slice(body);
    b
}

fn be(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

/// `moov` with one AVC video track (one sample per chunk).
fn moov(offsets: &[u64], sizes: &[u32], co64: bool) -> Vec<u8> {
    let mvhd = bx(b"mvhd", &[0u8; 100]);
    let mut hdlr = vec![0u8; 8];
    hdlr.extend_from_slice(b"vide");
    hdlr.extend_from_slice(&[0u8; 13]);
    let hdlr = bx(b"hdlr", &hdlr);
    let avcc = bx(b"avcC", &[1, 0x64, 0, 0x1F, 0xFF, 0xE0, 0]);
    let mut avc1 = vec![0u8; 78];
    avc1.extend(avcc);
    let avc1 = bx(b"avc1", &avc1);
    let mut stsd = vec![0u8; 4];
    stsd.extend_from_slice(&be(1));
    stsd.extend(avc1);
    let stsd = bx(b"stsd", &stsd);
    let mut stsz = vec![0u8; 4];
    stsz.extend_from_slice(&be(0));
    stsz.extend_from_slice(&be(sizes.len() as u32));
    for &s in sizes {
        stsz.extend_from_slice(&be(s));
    }
    let stsz = bx(b"stsz", &stsz);
    let mut stsc = vec![0u8; 4];
    stsc.extend_from_slice(&be(1));
    for v in [1, 1, 1] {
        stsc.extend_from_slice(&be(v));
    }
    let stsc = bx(b"stsc", &stsc);
    let mut co = vec![0u8; 4];
    co.extend_from_slice(&be(offsets.len() as u32));
    for &o in offsets {
        if co64 {
            co.extend_from_slice(&o.to_be_bytes());
        } else {
            co.extend_from_slice(&be(o as u32));
        }
    }
    let co = bx(if co64 { b"co64" } else { b"stco" }, &co);
    let stbl = bx(b"stbl", &[stsd, stsz, stsc, co].concat());
    let minf = bx(b"minf", &stbl);
    let mdia = bx(b"mdia", &[hdlr, minf].concat());
    let trak = bx(b"trak", &mdia);
    bx(b"moov", &[mvhd, trak].concat())
}

/// A synthetic AVC file of `n` samples of varying size below one cluster.
fn mp4(moov_last: bool, n: usize, seed: u32, co64: bool) -> Vec<u8> {
    let sizes: Vec<u32> = (0..n)
        .map(|i| 2500 + (i as u32 * 37 + seed * 101) % 900)
        .collect();
    let mut mdat = Vec::new();
    let mut rel = Vec::new();
    for (i, &s) in sizes.iter().enumerate() {
        rel.push(mdat.len() as u64);
        mdat.extend_from_slice(&be(s - 4));
        mdat.push(if i % 30 == 0 { 0x65 } else { 0x41 });
        mdat.extend(junk(seed + i as u32, s as usize - 5));
    }
    let ftyp = bx(b"ftyp", b"isom\0\0\0\0isomavc1");
    let moov_len = moov(&rel, &sizes, co64).len() as u64;
    let payload = if moov_last {
        ftyp.len() as u64 + 8
    } else {
        ftyp.len() as u64 + moov_len + 8
    };
    let offsets: Vec<u64> = rel.iter().map(|r| r + payload).collect();
    let moov = moov(&offsets, &sizes, co64);
    let mdat = bx(b"mdat", &mdat);
    if moov_last {
        [ftyp, mdat, moov].concat()
    } else {
        [ftyp, moov, mdat].concat()
    }
}

fn carve_at(disk: Vec<u8>, start: u64) -> Mp4Carve {
    let dev = MemDev(disk);
    let total = dev.total_size();
    carve_mp4(&dev, start, total, CL as u64, None)
}

#[test]
fn contiguous_mp4_is_unchanged() {
    for moov_last in [false, true] {
        let f = mp4(moov_last, 60, 1, false);
        let mut disk = vec![0u8; 1 << 20];
        put(&mut disk, 2 * CL, &f);
        assert!(matches!(
            carve_at(disk.clone(), 2 * CL as u64),
            Mp4Carve::Unknown
        ));
        let (dev, entries) = scan(disk);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].ext, "mp4");
        assert_eq!(runs(&entries[0]), [(2 * CL as u64, f.len() as u64)]);
        assert_eq!(content(&dev, &entries[0]), f);
    }
}

fn gap_fill(disk: &mut [u8], at: usize, gap: u32, decoy: &[u8]) {
    match gap {
        0 => {}
        1 => put(disk, at, &junk(at as u32, 20 * CL)),
        2 => {
            for i in 0..20 {
                put(disk, at + i * CL, &decoy[(i + 1) * CL..(i + 2) * CL]);
            }
        }
        _ => put(disk, at, &decoy[..CL]),
    }
}

fn check_all_splits(f: &[u8], co64: bool) {
    let decoy = mp4(false, 40, 99, co64);
    let clusters = f.len() / CL;
    // The header (ftyp + moov) stays in the first fragment.
    for split in 2..=clusters {
        let (a, b) = f.split_at(split * CL);
        for gap in 0..4 {
            let mut disk = vec![0u8; 2 << 20];
            put(&mut disk, 3 * CL, a);
            gap_fill(&mut disk, (3 + split) * CL, gap, &decoy);
            put(&mut disk, 90 * CL, b);
            match carve_at(disk, 3 * CL as u64) {
                Mp4Carve::Fragmented {
                    first_len,
                    second_off,
                    size,
                } => assert_eq!(
                    (first_len, second_off, size),
                    ((split * CL) as u64, (90 * CL) as u64, f.len() as u64),
                    "split {split}, gap {gap}"
                ),
                Mp4Carve::Unknown => {
                    // Cutting off the tail of a fast-start file after its last
                    // sample leaves nothing to rejoin.
                    assert!(
                        split * CL + 3000 > f.len(),
                        "not reassembled: split {split}, gap {gap}"
                    );
                }
            }
        }
    }
}

#[test]
fn fast_start_mp4_every_split_point_and_gap_kind() {
    check_all_splits(&mp4(false, 60, 1, false), false);
}

#[test]
fn moov_last_mp4_every_split_point_and_gap_kind() {
    check_all_splits(&mp4(true, 60, 2, false), false);
}

#[test]
fn co64_tables_work_too() {
    check_all_splits(&mp4(false, 40, 3, true), true);
    check_all_splits(&mp4(true, 40, 4, true), true);
}

#[test]
fn fragmented_mp4_is_reassembled_through_the_scanner() {
    for moov_last in [false, true] {
        let f = mp4(moov_last, 80, 5, false);
        let other = mp4(false, 40, 6, false);
        let (first, rest) = f.split_at(30 * CL);
        let mut disk = vec![0u8; 4 << 20];
        put(&mut disk, 2 * CL, first);
        put(&mut disk, 32 * CL, &other[3 * CL..6 * CL]);
        put(&mut disk, 200 * CL, rest);
        // An unrelated complete MP4 is still found as its own file.
        put(&mut disk, 600 * CL, &other);
        let (dev, entries) = scan(disk);
        assert_eq!(entries.len(), 2, "moov_last {moov_last}");
        assert_eq!(
            runs(&entries[0]),
            [
                (2 * CL as u64, 30 * CL as u64),
                (200 * CL as u64, rest.len() as u64)
            ]
        );
        assert_eq!(content(&dev, &entries[0]), f);
        assert_eq!(content(&dev, &entries[1]), other);
    }
}

#[test]
fn mp4_without_continuation_stays_a_single_run() {
    for moov_last in [false, true] {
        let f = mp4(moov_last, 60, 1, false);
        let (first, _) = f.split_at(20 * CL);
        let mut disk = vec![0u8; 1 << 20];
        put(&mut disk, 2 * CL, first);
        put(&mut disk, 22 * CL, &junk(9, 100 * CL));
        assert!(matches!(
            carve_at(disk.clone(), 2 * CL as u64),
            Mp4Carve::Unknown
        ));
        let (_, entries) = scan(disk);
        assert!(entries.iter().all(|e| runs(e).len() == 1));
    }
}

#[test]
fn three_fragments_are_not_joined() {
    let f = mp4(false, 80, 7, false);
    let mut disk = vec![0u8; 4 << 20];
    put(&mut disk, 0, &f[..20 * CL]);
    put(&mut disk, 100 * CL, &f[20 * CL..40 * CL]);
    put(&mut disk, 300 * CL, &f[40 * CL..]);
    assert!(matches!(carve_at(disk, 0), Mp4Carve::Unknown));
}

#[test]
fn random_junk_stays_bounded() {
    // Valid header and table, but the media data is junk and the disk is large.
    let f = mp4(false, 60, 1, false);
    let head_len = f.windows(4).position(|w| w == b"mdat").unwrap() + 4;
    let mut disk = junk(21, 80 << 20);
    put(&mut disk, 0, &f[..head_len]);
    let t = Instant::now();
    let r = carve_at(disk, 0);
    assert!(matches!(r, Mp4Carve::Unknown));
    assert!(t.elapsed().as_secs() < 30, "{:?}", t.elapsed());

    // moov-last header whose moov is nowhere to be found.
    let f = mp4(true, 60, 1, false);
    let mut disk = junk(22, 80 << 20);
    put(&mut disk, 0, &f[..32]);
    let t = Instant::now();
    let r = carve_at(disk, 0);
    assert!(matches!(r, Mp4Carve::Unknown));
    assert!(t.elapsed().as_secs() < 30, "{:?}", t.elapsed());
}

#[test]
fn only_a_video_whose_samples_are_there_is_confirmed() {
    for moov_last in [false, true] {
        let f = mp4(moov_last, 60, 1, false);
        let size = f.len() as u64;
        let mut disk = vec![0u8; 1 << 20];
        put(&mut disk, 2 * CL, &f);
        let check = |d: &[u8]| extent(&MemDev(d.to_vec()), 2 * CL as u64, size);
        assert_eq!(check(&disk), Extent::Confirmed);

        // A PNG header at a sector start inside the media data stays part of
        // the video.
        let mut planted = disk.clone();
        put(&mut planted, 2 * CL + 40 * 512, b"\x89PNG\r\n\x1a\n");
        let (_, entries) = scan(planted);
        assert_eq!(entries.len(), 1, "moov_last={moov_last}");

        // The space behind the header was reused.
        let from = if moov_last { 64 } else { 4096 };
        let until = f.len() - if moov_last { 4096 } else { 0 };
        put(&mut disk, 2 * CL + from, &junk(5, until - from));
        assert_eq!(check(&disk), Extent::Broken, "moov_last={moov_last}");
    }
}
