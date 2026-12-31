//! Fragmented-MP4/MOV recovery for the deep scan.
//!
//! The plain MP4 carve trusts the `mdat` box size, so a file whose media data
//! is split in two pieces comes out with foreign data in the middle (and, for
//! camera files that store `moov` last, without its `moov` at all).
//!
//! Here the video track's sample table (`stsz` + `stco`/`co64` + `stsc`) tells
//! where every sample must be. Samples of AVC / HEVC video are length-prefixed
//! NAL units, so a sample start can be checked on its own: the NAL length must
//! fit in the sample and the NAL header byte must be valid.
//!
//! * `moov` before `mdat`, or right after it: the table is read; a handful of
//!   spot checks tell whether the samples are where the table says. If not,
//!   the first sample that is wrong is found (binary search) and the cluster
//!   boundary before it is the end of the first fragment. The continuation is
//!   the shift `G` (a whole number of clusters, forward, in a bounded window)
//!   at which that sample and the ones after it check out again.
//! * `moov` last and not where the `mdat` size says it should be: it is looked
//!   for in the window (box header `moov` + `mvhd`); its position gives `G`,
//!   and its table is used as above.
//!
//! The break can only be placed between two valid sample starts. When that
//! range holds several cluster boundaries (large frames) the one where the
//! data on disk turns foreign (zeros, a known signature, an allocated
//! cluster) is taken, else the middle one: a wrong pick garbles part of one
//! frame, the rest of the file is intact. Two fragments only. Everything else
//! is [`Mp4Carve::Unknown`] and the plain carve is used.

use std::io;

use super::jpeg_frag::starts_with_known_signature;
use super::{is_sector_zero, Extent, MAX_CARVE_VIDEO};
use crate::core::device::BlockDevice;
use crate::core::freespace::AllocMap;

/// How far after the break the continuation is searched for.
const FRAG_WINDOW: u64 = 64 << 20;
const MAX_MOOV: u64 = 32 << 20;
const MAX_SAMPLES: usize = 4_000_000;
/// Cluster boundaries tried as the end of the first fragment.
const MAX_B_CANDS: u64 = 1024;
/// Shifts that passed the first-sample check and get the full check.
const MAX_ANCHOR_HITS: usize = 32;
/// Bytes of a sample looked at.
const PEEK: usize = 96;
/// Smaller samples say too little to be checked.
const MIN_SAMPLE: u32 = 16;

/// Outcome of [`carve_mp4`].
pub(super) enum Mp4Carve {
    /// First `first_len` bytes at the start offset, the rest at `second_off`.
    Fragmented {
        first_len: u64,
        second_off: u64,
        size: u64,
    },
    /// Not (provably) fragmented, or not supported: the caller uses the plain
    /// carve.
    Unknown,
}

// ---------------------------------------------------------------- Reading

/// File offset -> device offset for a file stored in one or two pieces.
#[derive(Clone, Copy)]
struct Map {
    start: u64,
    /// File offset where the second piece begins (`u64::MAX`: one piece).
    split: u64,
    /// Device offset of the second piece.
    second: u64,
}

impl Map {
    fn identity(start: u64) -> Map {
        Map {
            start,
            split: u64::MAX,
            second: 0,
        }
    }

    fn read(&self, dev: &dyn BlockDevice, o: u64, len: usize) -> Option<Vec<u8>> {
        let end = o.checked_add(len as u64)?;
        let rd = |at: u64, n: usize| -> io::Result<Vec<u8>> { dev.read_at(at, n) };
        if end <= self.split {
            rd(self.start + o, len).ok()
        } else if o >= self.split {
            rd(self.second + (o - self.split), len).ok()
        } else {
            let n1 = (self.split - o) as usize;
            let mut a = rd(self.start + o, n1).ok()?;
            if a.len() != n1 {
                return None;
            }
            a.extend_from_slice(&rd(self.second, len - n1).ok()?);
            Some(a)
        }
    }

    /// Largest file offset the device can hold.
    fn limit(&self, total: u64) -> u64 {
        if self.split == u64::MAX {
            total.saturating_sub(self.start)
        } else {
            self.split + total.saturating_sub(self.second)
        }
    }
}

/// Box type, size and header length of the box at file offset `pos`.
fn box_header(dev: &dyn BlockDevice, map: &Map, pos: u64) -> Option<([u8; 4], u64, u64)> {
    let b = map.read(dev, pos, 16)?;
    if b.len() < 8 {
        return None;
    }
    let typ = [b[4], b[5], b[6], b[7]];
    if !typ.iter().all(|&c| (0x20..=0x7E).contains(&c)) {
        return None;
    }
    let sz32 = u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let (size, hl) = match sz32 {
        0 => return None,
        1 if b.len() == 16 => (u64::from_be_bytes(b[8..16].try_into().ok()?), 16),
        1 => return None,
        n => (n, 8),
    };
    (size >= hl).then_some((typ, size, hl))
}

// ---------------------------------------------------------------- Sample table

struct Video {
    len_size: usize,
    hevc: bool,
    /// (file offset, size) of the samples, ordered by offset.
    samples: Vec<(u64, u32)>,
}

struct Boxes<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Iterator for Boxes<'a> {
    type Item = (&'a [u8], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let b = self.buf.get(self.pos..)?;
        if b.len() < 8 {
            return None;
        }
        let sz = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
        let (size, hl) = match sz {
            0 => (b.len(), 8),
            1 => (
                usize::try_from(u64::from_be_bytes(b.get(8..16)?.try_into().ok()?)).ok()?,
                16,
            ),
            n => (n, 8),
        };
        if size < hl || size > b.len() {
            return None;
        }
        self.pos += size;
        Some((&b[4..8], &b[hl..size]))
    }
}

fn boxes(buf: &[u8]) -> Boxes<'_> {
    Boxes { buf, pos: 0 }
}

fn child<'a>(buf: &'a [u8], typ: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(buf).find(|(t, _)| *t == typ).map(|(_, b)| b)
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Sample table of the first AVC / HEVC video track in a `moov` body.
fn parse_video(moov: &[u8], payload: u64, m_end: u64) -> Option<Video> {
    for (t, trak) in boxes(moov) {
        if t != b"trak" {
            continue;
        }
        let Some(mdia) = child(trak, b"mdia") else {
            continue;
        };
        if child(mdia, b"hdlr")
            .and_then(|h| h.get(8..12))
            .is_none_or(|t| t != b"vide")
        {
            continue;
        }
        let Some(stbl) = child(mdia, b"minf").and_then(|m| child(m, b"stbl")) else {
            continue;
        };
        let Some(stsd) = child(stbl, b"stsd") else {
            continue;
        };
        let Some((entry, ebody)) = boxes(stsd.get(8..)?).next() else {
            continue;
        };
        let hevc = match entry {
            b"avc1" | b"avc3" => false,
            b"hvc1" | b"hev1" => true,
            _ => continue,
        };
        let Some(cfg) = ebody
            .get(78..)
            .and_then(|e| child(e, if hevc { b"hvcC" } else { b"avcC" }))
        else {
            continue;
        };
        let ls = usize::from(*cfg.get(if hevc { 21 } else { 4 })? & 3) + 1;
        if ls != 2 && ls != 4 {
            continue;
        }
        let stsz = child(stbl, b"stsz")?;
        let stsc = child(stbl, b"stsc")?;
        let (co, co64) = match child(stbl, b"stco") {
            Some(c) => (c, false),
            None => (child(stbl, b"co64")?, true),
        };
        let samples = sample_offsets(stsz, stsc, co, co64, payload, m_end)?;
        return Some(Video {
            len_size: ls,
            hevc,
            samples,
        });
    }
    None
}

fn sample_offsets(
    stsz: &[u8],
    stsc: &[u8],
    co: &[u8],
    co64: bool,
    payload: u64,
    m_end: u64,
) -> Option<Vec<(u64, u32)>> {
    let fixed = u32_at(stsz, 4)?;
    let n = u32_at(stsz, 8)? as usize;
    let nchunks = u32_at(co, 4)? as usize;
    let nruns = u32_at(stsc, 4)? as usize;
    if n == 0 || n > MAX_SAMPLES || nchunks == 0 || nchunks > MAX_SAMPLES {
        return None;
    }
    let size_of = |i: usize| -> Option<u32> {
        if fixed != 0 {
            Some(fixed)
        } else {
            u32_at(stsz, 12 + 4 * i)
        }
    };
    let chunk_off = |i: usize| -> Option<u64> {
        if co64 {
            u64_at(co, 8 + 8 * i)
        } else {
            u32_at(co, 8 + 4 * i).map(u64::from)
        }
    };
    // A damaged count is found out while reading.
    let mut out = Vec::with_capacity(n.min(1 << 16));
    let mut si = 0usize;
    for e in 0..nruns.min(nchunks) {
        let first = u32_at(stsc, 8 + 12 * e)? as usize;
        let spc = u32_at(stsc, 12 + 12 * e)? as usize;
        let next = if e + 1 < nruns {
            u32_at(stsc, 8 + 12 * (e + 1))? as usize
        } else {
            nchunks + 1
        };
        if first == 0 || next < first {
            return None;
        }
        for chunk in first..next.min(nchunks + 1) {
            let mut off = chunk_off(chunk - 1)?;
            for _ in 0..spc {
                if si >= n {
                    break;
                }
                let sz = size_of(si)?;
                out.push((off, sz));
                off = off.checked_add(u64::from(sz))?;
                si += 1;
            }
        }
    }
    if si != n {
        return None;
    }
    // The table must describe this file's media data.
    let inside = out
        .iter()
        .filter(|&&(o, s)| o >= payload && o.saturating_add(u64::from(s)) <= m_end)
        .count();
    if inside * 10 < n * 9 {
        return None;
    }
    out.retain(|&(o, s)| s >= MIN_SAMPLE && o >= payload && o < m_end);
    out.sort_by_key(|&(o, _)| o);
    (out.len() >= 8).then_some(out)
}

/// Whether the first NAL units of a sample (`buf` holds its first bytes, the
/// whole sample is `size` bytes) are plausible: lengths fit, headers valid.
fn nal_ok(buf: &[u8], size: usize, ls: usize, hevc: bool) -> bool {
    let mut pos = 0usize;
    let mut seen = 0;
    while pos < size {
        let hb = pos + ls;
        if hb + if hevc { 2 } else { 1 } > buf.len() {
            break;
        }
        let l = if ls == 4 {
            u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize
        } else {
            usize::from(u16::from_be_bytes([buf[pos], buf[pos + 1]]))
        };
        if l == 0 || hb + l > size {
            return false;
        }
        let ok = if hevc {
            // forbidden bit 0, known type, base layer, temporal id + 1 >= 1
            buf[hb] & 0x80 == 0
                && (buf[hb] >> 1) & 0x3F <= 40
                && (((buf[hb] & 1) << 5) | (buf[hb + 1] >> 3)) == 0
                && buf[hb + 1] & 7 != 0
        } else {
            buf[hb] & 0x80 == 0 && (1..=23).contains(&(buf[hb] & 0x1F))
        };
        if !ok {
            return false;
        }
        seen += 1;
        pos = hb + l;
    }
    seen > 0
}

fn sample_valid(dev: &dyn BlockDevice, map: &Map, v: &Video, i: usize) -> bool {
    let (o, sz) = v.samples[i];
    let n = (sz as usize).min(PEEK);
    map.read(dev, o, n)
        .is_some_and(|b| b.len() == n && nal_ok(&b, sz as usize, v.len_size, v.hevc))
}

// ---------------------------------------------------------------- Search

/// Device offsets `base + j * cluster` (j = 1, 2, ... within the window) whose
/// following `need` bytes satisfy `pred`; returns the shifts `j * cluster`.
fn scan_shifted(
    dev: &dyn BlockDevice,
    base: u64,
    total: u64,
    cluster: u64,
    need: usize,
    alloc: Option<&AllocMap>,
    pred: &dyn Fn(&[u8]) -> bool,
) -> Vec<u64> {
    let per = ((4u64 << 20) / cluster).max(1);
    let jmax = FRAG_WINDOW / cluster;
    let mut out = Vec::new();
    let mut j = 1u64;
    while j <= jmax && out.len() < MAX_ANCHOR_HITS {
        let cnt = per.min(jmax - j + 1);
        let from = base + j * cluster;
        if from + need as u64 > total {
            break;
        }
        let len = (((cnt - 1) * cluster) as usize + need).min((total - from) as usize);
        let Ok(buf) = dev.read_at(from, len) else {
            break;
        };
        for t in 0..cnt {
            let o = (t * cluster) as usize;
            if o + need > buf.len() {
                break;
            }
            if alloc.is_some_and(|m| m.is_used(from + t * cluster)) {
                continue;
            }
            if pred(&buf[o..o + need]) {
                out.push((j + t) * cluster);
            }
        }
        j += cnt;
    }
    out
}

/// Clusters that may hold file data: not allocated, not empty, not the start
/// of another file.
fn cluster_free(dev: &dyn BlockDevice, at: u64, cluster: u64, alloc: Option<&AllocMap>) -> bool {
    if alloc.is_some_and(|m| m.is_used(at)) {
        return false;
    }
    let Ok(d) = dev.read_at(at, cluster.min(4096) as usize) else {
        return false;
    };
    d.len() >= 512 && !is_sector_zero(&d[..512]) && !starts_with_known_signature(&d)
}

/// The data at `at` is clearly not part of this video.
fn foreign_at(dev: &dyn BlockDevice, at: u64, cluster: u64, alloc: Option<&AllocMap>) -> bool {
    if alloc.is_some_and(|m| m.is_used(at)) {
        return true;
    }
    match dev.read_at(at, cluster.min(4096) as usize) {
        Ok(d) if d.len() >= 512 => is_sector_zero(&d[..512]) || starts_with_known_signature(&d),
        _ => false,
    }
}

/// Samples to check after the break at index `k`: the first 16 in a row, then
/// up to 32 spread over the rest, ending with the last one.
fn picks(k: usize, n: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (k..n.min(k + 16)).collect();
    if k + 16 < n {
        let rest = n - (k + 16);
        let m = rest.min(32);
        for j in 1..=m {
            v.push(k + 16 + (rest - 1) * j / m);
        }
    }
    v.dedup();
    v
}

fn validate_shifted(dev: &dyn BlockDevice, map: &Map, v: &Video, k: usize) -> bool {
    let idx = picks(k, v.samples.len());
    let mut ok = 0;
    for (j, &i) in idx.iter().enumerate() {
        if sample_valid(dev, map, v, i) {
            ok += 1;
        } else if j < 16 {
            return false;
        }
    }
    ok * 10 >= idx.len() * 9
}

struct Ctx<'a> {
    dev: &'a dyn BlockDevice,
    start: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&'a AllocMap>,
    payload: u64,
    m_end: u64,
}

/// Finds where the first fragment ends and by how much the rest is shifted.
/// `fixed_g`: the shift is already known (from the position of `moov`).
fn plan(cx: &Ctx, v: &Video, fixed_g: Option<u64>) -> Option<(u64, u64)> {
    let n = v.samples.len();
    let id = Map::identity(cx.start);
    // Spot checks, then a search for the first wrong sample.
    let mut spots = vec![n - 1, n / 2, n / 4, 3 * n / 4, 0, 1, n - 2];
    spots.sort_unstable();
    spots.dedup();
    let mut last_good: isize = -1;
    let mut bad: Option<usize> = None;
    for &s in &spots {
        if sample_valid(cx.dev, &id, v, s) {
            last_good = s as isize;
        } else {
            bad = Some(s);
            break;
        }
    }
    let k = match bad {
        None => n,
        Some(mut hi) => {
            let mut lo = last_good;
            while hi as isize - lo > 1 {
                let mid = (lo + (hi as isize - lo) / 2) as usize;
                if sample_valid(cx.dev, &id, v, mid) {
                    lo = mid as isize;
                } else {
                    hi = mid;
                }
            }
            hi
        }
    };
    if k == n && fixed_g.is_none() {
        return None; // everything is where the table says: not fragmented
    }
    // A sample inside foreign data can look valid by chance: also try the two
    // samples before the one the search stopped at.
    for back in 0..3usize {
        let Some(kk) = k.checked_sub(back) else {
            break;
        };
        if back > 0 && k == n {
            break;
        }
        if let Some(r) = plan_at(cx, v, kk, fixed_g) {
            return Some(r);
        }
    }
    None
}

/// [`plan`] for a first wrong sample `k` (`k == n`: none, the end of the media data).
fn plan_at(cx: &Ctx, v: &Video, k: usize, fixed_g: Option<u64>) -> Option<(u64, u64)> {
    let n = v.samples.len();
    // The break lies after the length field of sample k-1 (it checked out) and
    // within the bytes of sample k that were looked at (it did not).
    let lower = if k > 0 {
        v.samples[k - 1].0 + v.len_size as u64
    } else {
        cx.payload
    };
    let (upper, anchor) = if k < n {
        let (o, sz) = v.samples[k];
        let up = o + u64::from(sz).min(PEEK as u64);
        // First sample that starts after the break for sure; when there is
        // none (the last samples), sample k itself, which then starts at or
        // after the break.
        match v.samples.partition_point(|&(oo, _)| oo < up) {
            j if j < n => (up, j),
            _ => (o, k),
        }
    } else {
        (cx.m_end, n)
    };
    let first_b = (lower / cx.cluster + 1) * cx.cluster;
    if first_b > upper || (upper - first_b) / cx.cluster + 1 > MAX_B_CANDS {
        return None;
    }
    let cands: Vec<u64> = (0..)
        .map(|i| first_b + i * cx.cluster)
        .take_while(|&b| b <= upper)
        .collect();

    let shifts = match fixed_g {
        Some(g) => vec![g],
        None => {
            let &(o, sz) = v.samples.get(anchor)?;
            let need = (sz as usize).min(PEEK);
            scan_shifted(
                cx.dev,
                cx.start + o,
                cx.total,
                cx.cluster,
                need,
                cx.alloc,
                &|b| nal_ok(b, sz as usize, v.len_size, v.hevc),
            )
        }
    };
    for g in shifts {
        if anchor < n {
            let o = v.samples[anchor].0;
            let map = Map {
                start: cx.start,
                split: o,
                second: cx.start + o + g,
            };
            if !validate_shifted(cx.dev, &map, v, anchor) {
                continue;
            }
        }
        let ok: Vec<u64> = cands
            .iter()
            .copied()
            .filter(|&b| {
                cluster_free(cx.dev, cx.start + b + g, cx.cluster, cx.alloc)
                    && (k >= n || {
                        // The sample the break falls in or just before.
                        let m = Map {
                            start: cx.start,
                            split: b,
                            second: cx.start + b + g,
                        };
                        sample_valid(cx.dev, &m, v, k)
                    })
            })
            .collect();
        if ok.is_empty() {
            continue;
        }
        let b = ok
            .iter()
            .copied()
            .find(|&b| foreign_at(cx.dev, cx.start + b, cx.cluster, cx.alloc))
            .unwrap_or(ok[ok.len() / 2]);
        return Some((b, g));
    }
    None
}

/// File size following the top-level boxes, through the two-piece mapping.
fn walk_size(dev: &dyn BlockDevice, map: &Map, total: u64) -> Option<u64> {
    let limit = map.limit(total);
    let mut pos = 0u64;
    let mut saw = false;
    for _ in 0..256 {
        let Some((typ, size, _)) = box_header(dev, map, pos) else {
            break;
        };
        let end = pos.checked_add(size)?;
        if end > MAX_CARVE_VIDEO || end > limit {
            break;
        }
        if &typ == b"moov" || &typ == b"mdat" {
            saw = true;
        }
        pos = end;
    }
    (saw && pos >= 64).then_some(pos)
}

fn read_moov(dev: &dyn BlockDevice, at: u64, size: u64) -> Option<Vec<u8>> {
    if size > MAX_MOOV {
        return None;
    }
    let b = dev.read_at(at, size as usize).ok()?;
    (b.len() as u64 == size).then_some(b)
}

fn carve(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&AllocMap>,
) -> Option<(u64, u64, u64)> {
    let id = Map::identity(start);
    if id.read(dev, 0, 12)?.get(4..8)? != b"ftyp" {
        return None;
    }
    let mut pos = 0u64;
    let mut moov = None;
    let mut mdat = None;
    for _ in 0..64 {
        let (typ, size, hl) = box_header(dev, &id, pos)?;
        if &typ == b"moov" && moov.is_none() {
            moov = Some((pos, size, hl));
        }
        if &typ == b"mdat" {
            mdat = Some((pos, size, hl));
            break;
        }
        pos = pos.checked_add(size)?;
        if pos > MAX_CARVE_VIDEO {
            return None;
        }
    }
    let (mpos, msize, mhl) = mdat?;
    let m_end = mpos.checked_add(msize)?;
    let payload = mpos + mhl;
    if m_end > MAX_CARVE_VIDEO || start + m_end + 16 > total {
        return None;
    }
    let cx = Ctx {
        dev,
        start,
        total,
        cluster,
        alloc,
        payload,
        m_end,
    };

    // `moov` first, or right where the `mdat` size says it is.
    if moov.is_none() {
        moov = box_header(dev, &id, m_end)
            .filter(|b| &b.0 == b"moov")
            .map(|(_, size, hl)| (m_end, size, hl));
    }
    let moov_after = moov.is_none();
    let (b_rel, g) = if let Some((mp, ms, mh)) = moov {
        let body = read_moov(dev, start + mp + mh, ms - mh)?;
        let video = parse_video(&body, payload, m_end)?;
        plan(&cx, &video, None)?
    } else {
        // `moov` is somewhere after the break: find it.
        let is_moov = |b: &[u8]| {
            let sz = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
            &b[4..8] == b"moov" && (16..=MAX_MOOV as u32).contains(&sz) && &b[12..16] == b"mvhd"
        };
        let mut found = None;
        for g in scan_shifted(dev, start + m_end, total, cluster, 16, alloc, &is_moov) {
            let at = start + m_end + g;
            let size = u64::from(u32::from_be_bytes(
                dev.read_at(at, 4).ok()?.get(..4)?.try_into().ok()?,
            ));
            let Some(body) = read_moov(dev, at + 8, size - 8) else {
                continue;
            };
            let Some(video) = parse_video(&body, payload, m_end) else {
                continue;
            };
            if let Some(plan) = plan(&cx, &video, Some(g)) {
                found = Some(plan);
                break;
            }
        }
        found?
    };

    let map = Map {
        start,
        split: b_rel,
        second: start + b_rel + g,
    };
    let size = walk_size(dev, &map, total)?;
    // Found by its position: the walk must have reached it.
    let ok = if moov_after {
        size > m_end
    } else {
        size >= m_end
    };
    ok.then_some((b_rel, start + b_rel + g, size))
}

/// Whether the `size` bytes at `start` really hold this MP4 / MOV: it needs a
/// `moov`, and for video whose samples can be told apart (AVC, HEVC, Motion
/// JPEG) they must be where the chunk offset table says.
pub(super) fn extent(dev: &dyn BlockDevice, start: u64, size: u64) -> Extent {
    let id = Map::identity(start);
    let mut pos = 0u64;
    let mut moov = None;
    let mut mdat = None;
    for _ in 0..256 {
        if pos >= size {
            break;
        }
        let Some((typ, len, hl)) = box_header(dev, &id, pos) else {
            break;
        };
        match &typ {
            b"moov" => moov = moov.or(Some((pos + hl, len - hl))),
            b"mdat" => mdat = mdat.or(Some((pos + hl, pos.saturating_add(len)))),
            _ => {}
        }
        pos = pos.saturating_add(len);
    }
    let Some((at, len)) = moov else {
        return Extent::Broken;
    };
    let (Some(body), Some((payload, m_end))) = (read_moov(dev, start + at, len), mdat) else {
        return Extent::Claimed;
    };
    if let Some(video) = parse_video(&body, payload, m_end) {
        let idx = picks(0, video.samples.len());
        let good = idx
            .iter()
            .filter(|&&i| sample_valid(dev, &id, &video, i))
            .count();
        return if good * 10 >= idx.len() * 9 {
            Extent::Confirmed
        } else {
            Extent::Broken
        };
    }
    match jpeg_samples(&body, payload, m_end) {
        Some(samples) => {
            let idx = picks(0, samples.len());
            let good = idx
                .iter()
                .filter(|&&i| {
                    id.read(dev, samples[i].0, 2)
                        .is_some_and(|b| b == [0xFF, 0xD8])
                })
                .count();
            if good * 10 >= idx.len() * 9 {
                Extent::Confirmed
            } else {
                Extent::Broken
            }
        }
        None => Extent::Claimed,
    }
}

/// Sample table of a Motion JPEG video track (older cameras).
fn jpeg_samples(moov: &[u8], payload: u64, m_end: u64) -> Option<Vec<(u64, u32)>> {
    boxes(moov)
        .filter(|(t, _)| *t == b"trak")
        .find_map(|(_, trak)| {
            let stbl = child(child(child(trak, b"mdia")?, b"minf")?, b"stbl")?;
            let (entry, _) = boxes(child(stbl, b"stsd")?.get(8..)?).next()?;
            if !matches!(entry, b"jpeg" | b"mjpa" | b"mjpb") {
                return None;
            }
            let (co, co64) = match child(stbl, b"stco") {
                Some(c) => (c, false),
                None => (child(stbl, b"co64")?, true),
            };
            sample_offsets(
                child(stbl, b"stsz")?,
                child(stbl, b"stsc")?,
                co,
                co64,
                payload,
                m_end,
            )
        })
}

/// Sizes the MP4 / MOV at `start`. A file whose media data is split in two
/// pieces is reassembled when its sample table shows where the pieces are.
/// `cluster` is the file system's cluster size (4096 when unknown).
pub(super) fn carve_mp4(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&AllocMap>,
) -> Mp4Carve {
    match carve(dev, start, total, cluster.max(512), alloc) {
        Some((first_len, second_off, size)) => Mp4Carve::Fragmented {
            first_len,
            second_off,
            size,
        },
        None => Mp4Carve::Unknown,
    }
}

#[cfg(test)]
mod tests;
