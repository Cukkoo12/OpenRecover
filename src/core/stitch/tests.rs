use super::*;
use std::io;

const CL: usize = 512;

struct MemDev(Vec<u8>);
impl BlockDevice for MemDev {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let start = (offset as usize).min(self.0.len());
        Ok(self.0[start..(start + len).min(self.0.len())].to_vec())
    }
    fn total_size(&self) -> u64 {
        self.0.len() as u64
    }
    fn sector_size(&self) -> u32 {
        512
    }
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend(kind);
    b.extend(body);
    b
}

fn nums(n: &[u32]) -> Vec<u8> {
    n.iter().flat_map(|n| n.to_be_bytes()).collect()
}

/// A video of `count` frames of 60 to 260 bytes, some of them two units, its
/// index before or behind them. Every byte differs with `seed`.
pub(crate) fn video(seed: u32, count: usize, index_first: bool, hevc: bool) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    let mut random = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    let mut data = Vec::new();
    let mut sizes = Vec::new();
    for _ in 0..count {
        let before = data.len();
        for _ in 0..1 + random() % 2 {
            let len = 60 + random() % 70;
            data.extend(len.to_be_bytes());
            data.extend(if hevc { [0x02, 0x01] } else { [0x41, 0x9A] });
            data.extend((2..len).map(|_| (random() >> 8) as u8));
        }
        sizes.push((data.len() - before) as u32);
    }
    let ftyp = mp4_box(b"ftyp", b"isom\0\0\0\0isom");
    let moov = |at: u32| {
        let mut entry = vec![0u8; 78];
        entry.extend(if hevc {
            let mut c = [0u8; 23];
            c[21] = 3;
            mp4_box(b"hvcC", &c)
        } else {
            mp4_box(b"avcC", &[1, 100, 0, 31, 0xFF])
        });
        let mut stsd = nums(&[0, 1]);
        stsd.extend(mp4_box(if hevc { b"hvc1" } else { b"avc1" }, &entry));
        let mut stsz = nums(&[0, 0, count as u32]);
        stsz.extend(nums(&sizes));
        // Chunks of four frames.
        let offsets: Vec<u32> = (0..count)
            .step_by(4)
            .map(|i| at + sizes[..i].iter().sum::<u32>())
            .collect();
        let mut stco = nums(&[0, offsets.len() as u32]);
        stco.extend(nums(&offsets));
        let stbl = [
            mp4_box(b"stsd", &stsd),
            mp4_box(b"stsc", &nums(&[0, 1, 1, 4, 1])),
            mp4_box(b"stsz", &stsz),
            mp4_box(b"stco", &stco),
        ]
        .concat();
        let minf = mp4_box(b"minf", &mp4_box(b"stbl", &stbl));
        let trak = mp4_box(b"trak", &mp4_box(b"mdia", &minf));
        mp4_box(b"moov", &[mp4_box(b"mvhd", &[0; 100]), trak].concat())
    };
    let index = moov(0).len();
    if index_first {
        let at = (ftyp.len() + index + 8) as u32;
        [ftyp, moov(at), mp4_box(b"mdat", &data)].concat()
    } else {
        let at = (ftyp.len() + 8) as u32;
        [ftyp, mp4_box(b"mdat", &data), moov(at)].concat()
    }
}

/// A volume with `files` in the given runs of clusters, noise everywhere else.
fn volume(count: usize, files: &[(&[u8], &[Range<u32>])]) -> Vec<u8> {
    let mut img: Vec<u8> = (0..count * CL)
        .map(|i| ((i * 7919) >> 5) as u8 | 1)
        .collect();
    for (data, runs) in files {
        let clusters = runs.iter().cloned().flatten();
        for (piece, c) in data.chunks(CL).zip(clusters) {
            let at = (c as usize - 2) * CL;
            img[at..at + piece.len()].copy_from_slice(piece);
        }
    }
    img
}

fn run(img: Vec<u8>, files: &[(u32, u64)], used: &[u32]) -> (Vec<u8>, Vec<Option<Pieces>>) {
    let dev = MemDev(img);
    let starts = files.iter().map(|f| f.0).collect();
    let vol = Volume {
        dev: &dev,
        base: 0,
        cluster: CL as u64,
        count: dev.total_size() / CL as u64,
        in_use: &|off, _| used.contains(&((off / CL as u64) as u32 + 2)),
        starts: &starts,
    };
    let cancel = AtomicBool::new(false);
    let found = reassemble(&vol, files, u64::MAX, &cancel, &mut |_, _| {});
    (dev.0, found)
}

fn bytes(img: &[u8], p: &Pieces, size: usize) -> Vec<u8> {
    let mut out: Vec<u8> = p
        .clusters
        .iter()
        .flat_map(|&c| match c {
            0 => vec![0; CL],
            c => img[(c as usize - 2) * CL..][..CL].to_vec(),
        })
        .collect();
    out.truncate(size);
    out
}

fn clusters(data: &[u8]) -> u32 {
    data.len().div_ceil(CL) as u32
}

#[test]
fn a_video_in_one_piece_is_left_as_it_is() {
    for hevc in [false, true] {
        let v = video(1, 400, true, hevc);
        let img = volume(400, &[(&v, std::slice::from_ref(&(10..10 + clusters(&v))))]);
        let (img, found) = run(img, &[(10, v.len() as u64)], &[]);
        let p = found[0].as_ref().unwrap();
        assert!(p.whole);
        assert_eq!(bytes(&img, p, v.len()), v);
    }
}

#[test]
fn videos_in_pieces_are_put_back_together() {
    // Written in turns, as two copies at once are; the third piece of the first
    // one lies in front of its others.
    for (first, hevc) in [(true, false), (false, false), (true, true), (false, true)] {
        let a = video(2, 500, first, hevc);
        let b = video(3, 421, true, hevc);
        let (na, nb) = (clusters(&a), clusters(&b));
        let a_runs = [100..140, 180..230, 20..20 + (na - 90)];
        let b_runs = [140..180, 230..230 + (nb - 40)];
        let img = volume(700, &[(&a, &a_runs), (&b, &b_runs)]);
        let files = [(100, a.len() as u64), (140, b.len() as u64)];
        let (img, found) = run(img, &files, &[]);
        for (data, p) in [&a, &b].into_iter().zip(&found) {
            let p = p.as_ref().unwrap();
            assert!(bytes(&img, p, data.len()) == *data, "{first} {hevc}");
        }
        assert!(found[1].as_ref().unwrap().whole);
    }
}

#[test]
fn a_last_cluster_with_nothing_to_check_is_not_taken_for_granted() {
    // The last unit starts in the cluster before the last one, which lies apart.
    let v = (1..)
        .map(|seed| video(seed, 200, true, false))
        .find(|v| v.len() % CL < 40)
        .unwrap();
    let n = clusters(&v);
    let runs = [10..50, 100..100 + (n - 41), 300..301];
    let img = volume(400, &[(&v, &runs)]);
    let (_, found) = run(img, &[(10, v.len() as u64)], &[]);
    assert!(!found[0].as_ref().unwrap().whole);
}

#[test]
fn a_piece_in_a_newer_file_is_not_taken() {
    let v = video(4, 400, true, false);
    let n = clusters(&v);
    let runs = [10..60, 200..200 + (n - 50)];
    // A copy of the rest that belongs to a live file, in front of the real one.
    let mut img = volume(500, &[(&v, &runs)]);
    img.copy_within(198 * CL..(198 + n as usize - 50) * CL, 78 * CL);
    let used: Vec<u32> = (80..80 + n - 50).collect();
    let (img, found) = run(img, &[(10, v.len() as u64)], &used);
    let p = found[0].as_ref().unwrap();
    assert!(bytes(&img, p, v.len()) == v);
}

#[test]
fn boxes_with_other_names_are_passed_over() {
    let v = video(10, 100, false, false);
    let index = v.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    let v = [&v[..index], &mp4_box(b"abcd", &[0; 40]), &v[index..]].concat();
    let img = volume(300, &[(&v, std::slice::from_ref(&(10..10 + clusters(&v))))]);
    let (_, found) = run(img, &[(10, v.len() as u64)], &[]);
    assert!(found[0].as_ref().unwrap().whole);
}

#[test]
fn a_video_whose_index_is_in_pieces_is_not_called_whole() {
    let v = video(11, 600, true, false);
    let n = clusters(&v);
    let img = volume(600, &[(&v, &[10..12, 200..200 + (n - 2)])]);
    let (_, found) = run(img, &[(10, v.len() as u64)], &[]);
    assert!(!found[0].as_ref().unwrap().whole);
}

#[test]
fn videos_that_cannot_be_checked_are_let_be() {
    // Another codec, in an index that is all there.
    let v = video(12, 100, true, false);
    let at = v.windows(4).position(|w| w == b"avc1").unwrap();
    let mut other = v.clone();
    other[at..at + 4].copy_from_slice(b"av01");
    let img = volume(
        300,
        &[(&other, std::slice::from_ref(&(10..10 + clusters(&v))))],
    );
    let (_, found) = run(img, &[(10, v.len() as u64)], &[]);
    assert!(found[0].is_none());
}

#[test]
fn a_whole_copy_keeps_its_clusters() {
    let v = video(8, 400, true, false);
    let n = clusters(&v);
    let whole = 100..100 + n;
    let runs = [10..60, 400..400 + (n - 50)];
    let img = volume(700, &[(&v, &runs), (&v, std::slice::from_ref(&whole))]);
    let size = v.len() as u64;
    let (img, found) = run(img, &[(10, size), (100, size)], &[]);
    let p = found[0].as_ref().unwrap();
    assert!(p.clusters.iter().all(|c| !whole.contains(c)));
    assert!(bytes(&img, p, v.len()) == v);
}

#[test]
fn a_lost_piece_costs_no_more_than_itself() {
    let v = video(5, 1200, true, false);
    let n = clusters(&v);
    assert!(n > 250, "{n}");
    let runs = [10..60, 300..320, 400..400 + (n - 70)];
    let mut img = volume(900, &[(&v, &runs)]);
    img[298 * CL..318 * CL].fill(0);
    let (img, found) = run(img, &[(10, v.len() as u64)], &[]);
    let p = found[0].as_ref().unwrap();
    assert!(!p.whole);
    let got = bytes(&img, p, v.len());
    let wrong = v
        .chunks(CL)
        .zip(got.chunks(CL))
        .filter(|(a, b)| a != b)
        .count();
    assert!((1..=22).contains(&wrong), "{wrong}");
}

#[test]
fn a_video_whose_rest_is_gone_is_not_called_whole() {
    let v = video(6, 400, true, false);
    let mut img = volume(400, &[(&v, std::slice::from_ref(&(10..10 + clusters(&v))))]);
    img[60 * CL..].fill(0);
    let (_, found) = run(img, &[(10, v.len() as u64)], &[]);
    assert!(!found[0].as_ref().unwrap().whole);
}

#[test]
fn damaged_and_other_files_are_let_be() {
    let v = video(7, 100, true, false);
    // Not a video, too short, past the end, and an index full of nonsense.
    let mut bad = v.clone();
    for b in &mut bad[60..200] {
        *b = 0xFF;
    }
    let img = volume(
        300,
        &[(&bad, std::slice::from_ref(&(10..10 + clusters(&v))))],
    );
    let files = [
        (200, 5000),
        (10, 20),
        (299, 1 << 40),
        (900, 900),
        (10, v.len() as u64),
    ];
    let (_, found) = run(img, &files, &[]);
    assert!(found.iter().all(|f| f.as_ref().is_none_or(|p| !p.whole)));
}

/// Videos cut at random and strewn over the volume in any order, some pieces
/// overwritten: what is called whole has to be byte for byte the same. Only
/// when a video looks like one piece and nothing in its last cluster can be
/// checked, nothing gives away that this cluster was somewhere else.
#[test]
fn nothing_wrong_is_called_whole() {
    let mut x = 88_172_645_463_325_252u64;
    let mut random = |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let (mut whole, mut same, mut all) = (0, 0, 0);
    for round in 0..150 {
        let videos: Vec<Vec<u8>> = (0..3)
            .map(|i| {
                video(
                    round * 3 + i + 20,
                    150 + random(350),
                    random(3) > 0,
                    random(3) == 0,
                )
            })
            .collect();
        // Every piece: which video, and which of its clusters.
        let mut pieces: Vec<(usize, Range<u32>)> = Vec::new();
        for (i, v) in videos.iter().enumerate() {
            let mut at = 0;
            while at < clusters(v) {
                let end = (at + 1 + random(60) as u32).min(clusters(v));
                pieces.push((i, at..end));
                at = end;
            }
        }
        for i in (1..pieces.len()).rev() {
            pieces.swap(i, random(i + 1));
        }
        let mut map: Vec<Vec<u32>> = videos
            .iter()
            .map(|v| vec![0; clusters(v) as usize])
            .collect();
        let mut next = 2;
        for (i, piece) in pieces {
            if random(2) == 0 {
                next += random(9) as u32;
            }
            for k in piece {
                map[i][k as usize] = next;
                next += 1;
            }
        }
        let mut img = volume(next as usize + 40, &[]);
        for (v, m) in videos.iter().zip(&map) {
            for (piece, &c) in v.chunks(CL).zip(m) {
                let at = (c as usize - 2) * CL;
                img[at..at + piece.len()].copy_from_slice(piece);
            }
        }
        if random(3) == 0 {
            let at = random(next as usize - 12) * CL;
            img[at..at + 10 * CL].fill(0x33);
        }
        let files: Vec<(u32, u64)> = videos
            .iter()
            .zip(&map)
            .map(|(v, m)| (m[0], v.len() as u64))
            .collect();
        let (img, found) = run(img, &files, &[]);
        for (i, (v, p)) in videos.iter().zip(&found).enumerate() {
            all += 1;
            let Some(p) = p else { continue };
            let is_same = bytes(&img, p, v.len()) == *v;
            same += usize::from(is_same);
            whole += usize::from(p.whole);
            let one_piece = p.clusters.windows(2).all(|w| w[1] == w[0] + 1);
            let last_only = p
                .clusters
                .iter()
                .zip(&map[i])
                .filter(|(a, b)| a != b)
                .count()
                == 1;
            assert!(
                is_same || !p.whole || (one_piece && last_only),
                "round {round}"
            );
        }
    }
    println!("{all} videos, {same} the same, {whole} called whole");
    assert!(same * 2 > all && whole * 3 > all, "{same} {whole} of {all}");
}
