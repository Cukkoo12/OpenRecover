use super::*;
use crate::core::carver::frag_test_util::*;
use std::time::Instant;

fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = (data.len() as u32).to_be_bytes().to_vec();
    c.extend_from_slice(tag);
    c.extend_from_slice(data);
    let mut h = Hasher::new();
    h.update(tag);
    h.update(data);
    c.extend_from_slice(&h.finalize().to_be_bytes());
    c
}

/// A PNG with the given IDAT chunk sizes (random payloads, valid CRCs).
fn png(seed: u32, idats: &[usize]) -> Vec<u8> {
    let mut f = b"\x89PNG\r\n\x1a\n".to_vec();
    f.extend(chunk(b"IHDR", &[0, 0, 0, 64, 0, 0, 0, 64, 8, 2, 0, 0, 0]));
    for (i, &n) in idats.iter().enumerate() {
        f.extend(chunk(b"IDAT", &junk(seed + i as u32, n)));
    }
    f.extend(chunk(b"IEND", &[]));
    f
}

fn carve_at(disk: Vec<u8>, start: u64) -> PngCarve {
    let dev = MemDev(disk);
    let total = dev.total_size();
    carve_png(&dev, start, total, CL as u64, None)
}

#[test]
fn contiguous_png_is_whole_and_unchanged() {
    let f = png(1, &[5000, 7000, 6000]);
    let mut disk = vec![0u8; 1 << 20];
    put(&mut disk, 2 * CL, &f);
    let (dev, entries) = scan(disk);
    assert_eq!(entries.len(), 1);
    assert_eq!(runs(&entries[0]), [(2 * CL as u64, f.len() as u64)]);
    assert_eq!(content(&dev, &entries[0]), f);
}

#[test]
fn two_fragment_png_is_reassembled_byte_identical() {
    let f = png(1, &[5000, 7000, 6000, 4000]);
    let other = png(9, &[9000, 9000]);
    let (first, rest) = f.split_at(3 * CL);
    let mut disk = vec![0u8; 2 << 20];
    put(&mut disk, 2 * CL, first);
    // Fragment 1 ends at 5 * CL. Gap: data of another PNG, noise, zeros,
    // another file's start.
    let b = 5 * CL;
    put(&mut disk, b, &other[CL..2 * CL]);
    put(&mut disk, b + CL, &junk(5, CL));
    put(&mut disk, b + 3 * CL, &other[2 * CL..3 * CL]);
    put(&mut disk, 40 * CL, rest);
    // An unrelated complete PNG later on is still found as its own file.
    put(&mut disk, 100 * CL, &other);

    let (dev, entries) = scan(disk);
    assert_eq!(
        entries.len(),
        2,
        "{:?}",
        entries.iter().map(runs).collect::<Vec<_>>()
    );
    let e = &entries[0];
    assert_eq!(e.ext, "png");
    assert_eq!(
        runs(e),
        [
            (2 * CL as u64, 3 * CL as u64),
            (40 * CL as u64, rest.len() as u64)
        ]
    );
    assert_eq!(content(&dev, e), f);
    assert_eq!(runs(&entries[1]), [(100 * CL as u64, other.len() as u64)]);
    assert_eq!(content(&dev, &entries[1]), other);
}

fn check_all_splits(f: &[u8]) {
    let decoy = png(77, &[40000]);
    let clusters = f.len() / CL;
    for split in 1..=clusters {
        let (a, b) = f.split_at(split * CL);
        for gap in 0..4 {
            let mut disk = vec![0u8; 1 << 20];
            put(&mut disk, 0, a);
            match gap {
                0 => {}
                1 => put(&mut disk, split * CL, &junk(split as u32, 20 * CL)),
                2 => {
                    for i in 0..20 {
                        let j = i % 8 + 1;
                        let d = &decoy[j * CL..(j + 1) * CL];
                        put(&mut disk, (split + i) * CL, d);
                    }
                }
                _ => put(&mut disk, split * CL, &decoy[..CL]),
            }
            put(&mut disk, 67 * CL, b);
            match carve_at(disk, 0) {
                PngCarve::Fragmented {
                    first_len,
                    second_off,
                    size,
                } => assert_eq!(
                    (first_len, second_off, size),
                    ((split * CL) as u64, (67 * CL) as u64, f.len() as u64),
                    "split {split}, gap {gap}"
                ),
                PngCarve::Whole(_) => {
                    // The cut fell after the last byte: nothing to join.
                    assert!(split * CL >= f.len(), "split {split}, gap {gap}");
                }
                PngCarve::Unknown => panic!("not reassembled: split {split}, gap {gap}"),
            }
        }
    }
}

#[test]
fn every_split_point_and_gap_kind_is_recovered() {
    check_all_splits(&png(3, &[5000, 7000, 6000, 4000]));
}

#[test]
fn single_large_idat_is_recovered() {
    check_all_splits(&png(4, &[60000]));
}

#[test]
fn break_exactly_at_a_chunk_boundary_and_inside_a_header() {
    // First IDAT ends exactly on the cluster boundary: the next chunk header
    // is entirely in the continuation.
    check_all_splits(&png(5, &[CL - 45, 6000, 5000]));
    // The next chunk header straddles the boundary (3 or 7 bytes before it).
    check_all_splits(&png(6, &[CL - 45 - 3, 6000, 5000]));
    check_all_splits(&png(7, &[CL - 45 - 7, 6000, 5000]));
}

#[test]
fn png_without_continuation_stays_a_single_run() {
    let f = png(1, &[5000, 7000, 6000, 4000]);
    let (first, _) = f.split_at(3 * CL);
    let mut disk = vec![0u8; 1 << 20];
    put(&mut disk, 2 * CL, first);
    put(&mut disk, 5 * CL, &junk(9, 30 * CL));
    let (_, entries) = scan(disk);
    assert!(entries.iter().all(|e| runs(e).len() == 1));
}

#[test]
fn corrupt_crc_inside_one_cluster_is_not_joined() {
    let mut f = png(1, &[1000, 1000]);
    f[100] ^= 0xFF; // payload bit rot, no boundary inside the chunk
    let mut disk = vec![0u8; 1 << 20];
    put(&mut disk, 0, &f);
    put(&mut disk, 10 * CL, &junk(2, 40 * CL));
    assert!(matches!(carve_at(disk, 0), PngCarve::Unknown));
}

#[test]
fn random_junk_after_a_png_header_stays_bounded() {
    // A valid signature + IHDR, then an IDAT header claiming 8 MB of junk.
    let mut disk = junk(11, 48 << 20);
    let mut head = b"\x89PNG\r\n\x1a\n".to_vec();
    head.extend(chunk(b"IHDR", &[0, 0, 0, 64, 0, 0, 0, 64, 8, 2, 0, 0, 0]));
    head.extend_from_slice(&(8u32 << 20).to_be_bytes());
    head.extend_from_slice(b"IDAT");
    put(&mut disk, 0, &head);
    let t = Instant::now();
    let r = carve_at(disk, 0);
    assert!(matches!(r, PngCarve::Unknown));
    assert!(t.elapsed().as_secs() < 30, "{:?}", t.elapsed());
}
