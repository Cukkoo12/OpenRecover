//! Fragmented-PNG recovery for the deep scan.
//!
//! A PNG is walked chunk by chunk from its signature, and every chunk's CRC32
//! is checked. A file stored in one piece reaches `IEND` with all CRCs valid
//! and is carved as usual. When a chunk fails (its header is garbage, or its
//! CRC does not match), the file is fragmented there: the first part ends at a
//! cluster boundary inside that chunk and the rest of the chunk continues in
//! some later cluster.
//!
//! The search tries every cluster boundary inside the broken chunk as the end
//! of the first fragment and every later cluster in a bounded window as the
//! start of the second. A pair is accepted only when
//!
//! 1. the bytes right after the chunk's end in the continuation look like the
//!    header of a known chunk type (cheap filter, removes nearly every pair),
//! 2. the chunk's CRC32 over first part + continuation matches, and
//! 3. every following chunk of the second fragment passes its CRC up to `IEND`.
//!
//! Two fragments only, the second one after the first. Anything else is
//! reported as [`PngCarve::Unknown`] and left to the plain chunk walk.

use crc32fast::Hasher;

use super::jpeg_frag::starts_with_known_signature;
use super::{is_sector_zero, MAX_CARVE_IMAGE};
use crate::core::device::BlockDevice;
use crate::core::freespace::AllocMap;

/// How far after the break the continuation is searched for.
const FRAG_WINDOW: u64 = 32 << 20;
const MAX_CHUNKS: usize = 8192;
const READ_CHUNK: usize = 256 * 1024;
/// Upper bound on (end of first fragment, start of second) pairs examined.
const MAX_PAIRS: u64 = 16_000_000;
/// Upper bound on bytes hashed while testing pairs that passed the cheap filter.
const CRC_BUDGET: u64 = 512 << 20;

/// Chunk types that may follow an image data chunk (or any other chunk).
const KNOWN_TAGS: &[&[u8; 4]] = &[
    b"IDAT", b"IEND", b"PLTE", b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB", b"cICP",
    b"mDCV", b"cLLI", b"tEXt", b"zTXt", b"iTXt", b"bKGD", b"hIST", b"pHYs", b"sPLT", b"eXIf",
    b"tIME", b"acTL", b"fcTL", b"fdAT", b"oFFs", b"pCAL", b"sCAL", b"sTER", b"vpAg", b"caNv",
    b"prVW", b"mkBT", b"mkTS", b"mkBS", b"mkBF",
];

/// Outcome of [`carve_png`].
pub(super) enum PngCarve {
    /// Contiguous file of this size: every chunk CRC valid up to `IEND`.
    Whole(u64),
    /// First `first_len` bytes at the start offset, the rest at `second_off`.
    Fragmented {
        first_len: u64,
        second_off: u64,
        size: u64,
    },
    /// Broken in a way two fragments do not explain (or not at all): the
    /// caller falls back to the plain chunk walk.
    Unknown,
}

enum Bad {
    /// The 8 header bytes do not describe a chunk that fits.
    Header([u8; 8]),
    Io,
}

struct Scanned {
    len: u64,
    tag: [u8; 4],
    crc_ok: bool,
    /// CRC state over `tag + data` up to each cluster boundary inside the chunk
    /// (only kept when the CRC failed).
    snaps: Vec<(u64, Hasher)>,
}

/// Reads one chunk at `at` and checks its CRC. `grid` is `(file start, cluster)`:
/// hasher snapshots are recorded at the cluster boundaries inside the data.
fn scan_chunk(
    dev: &dyn BlockDevice,
    at: u64,
    total: u64,
    grid: Option<(u64, u64)>,
) -> Result<Scanned, Bad> {
    let hdr = dev.read_at(at, 8).map_err(|_| Bad::Io)?;
    if hdr.len() < 8 {
        return Err(Bad::Io);
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&hdr);
    let len = u64::from(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]));
    let tag = [raw[4], raw[5], raw[6], raw[7]];
    if !tag.iter().all(|b| b.is_ascii_alphabetic())
        || len > MAX_CARVE_IMAGE
        || at.saturating_add(12 + len) > total
    {
        return Err(Bad::Header(raw));
    }
    let mut h = Hasher::new();
    h.update(&tag);
    let mut snaps = Vec::new();
    let data_start = at + 8;
    let data_end = data_start + len;
    let mut next_b = grid.map(|(s, c)| s + (data_start - s).div_ceil(c) * c);
    let step = grid.map_or(0, |(_, c)| c);
    let mut cur = data_start;
    while cur < data_end {
        let n = READ_CHUNK.min((data_end - cur) as usize);
        let buf = dev.read_at(cur, n).map_err(|_| Bad::Io)?;
        if buf.len() != n {
            return Err(Bad::Io);
        }
        let mut i = 0usize;
        while let Some(b) = next_b {
            if b > cur + n as u64 {
                break;
            }
            let k = (b - cur) as usize;
            h.update(&buf[i..k]);
            i = k;
            snaps.push((b, h.clone()));
            next_b = Some(b + step);
        }
        h.update(&buf[i..]);
        cur += n as u64;
    }
    let stored = dev.read_at(data_end, 4).map_err(|_| Bad::Io)?;
    if stored.len() < 4 {
        return Err(Bad::Io);
    }
    let crc_ok = h.finalize() == u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
    if crc_ok {
        snaps.clear();
    }
    Ok(Scanned {
        len,
        tag,
        crc_ok,
        snaps,
    })
}

/// A possible end of the first fragment inside the broken chunk.
struct Cand {
    /// Device offset of the boundary (first byte of the continuation's place).
    boundary: u64,
    /// Chunk bytes before the boundary.
    a_len: usize,
    /// CRC state over chunk bytes `[4, a_len)`.
    hasher: Hasher,
}

/// Walks the chunks that follow in the second fragment; they must all pass their
/// CRC up to `IEND`. Returns the bytes from `at` through `IEND`.
fn walk_to_iend(dev: &dyn BlockDevice, at: u64, total: u64, used: u64) -> Option<u64> {
    let mut pos = at;
    for _ in 0..MAX_CHUNKS {
        let ch = scan_chunk(dev, pos, total, None).ok()?;
        if !ch.crc_ok {
            return None;
        }
        pos += 12 + ch.len;
        if used + (pos - at) > MAX_CARVE_IMAGE {
            return None;
        }
        if &ch.tag == b"IEND" && ch.len == 0 {
            return Some(pos - at);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn find_second(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&AllocMap>,
    at: u64,
    raw: [u8; 8],
    broken: Option<Scanned>,
) -> Option<(u64, u64, u64)> {
    // Boundaries inside the 8 header bytes: the header is partly in the
    // continuation. Boundaries inside the data come from the chunk scan.
    let mut cands: Vec<Cand> = Vec::new();
    let mut b = start + (at - start).div_ceil(cluster) * cluster;
    while b < at + 8 {
        let a_len = (b - at) as usize;
        let mut hasher = Hasher::new();
        if a_len > 4 {
            hasher.update(&raw[4..a_len]);
        }
        cands.push(Cand {
            boundary: b,
            a_len,
            hasher,
        });
        b += cluster;
    }
    if let Some(ch) = broken {
        for (b, hasher) in ch.snaps {
            cands.push(Cand {
                boundary: b,
                a_len: (b - at) as usize,
                hasher,
            });
        }
    }
    let b_min = cands.first()?.boundary;
    let window_end = b_min.saturating_add(FRAG_WINDOW).min(total);
    let base = b_min + cluster;
    if base + 512 > window_end {
        return None;
    }
    let mut win = Vec::with_capacity((window_end - base) as usize);
    let mut at_w = base;
    while at_w < window_end {
        let n = (4usize << 20).min((window_end - at_w) as usize);
        let chunk = dev.read_at(at_w, n).ok()?;
        if chunk.is_empty() {
            break;
        }
        at_w += chunk.len() as u64;
        win.extend_from_slice(&chunk);
    }
    let win_end = base + win.len() as u64;

    // Clusters that can start a continuation.
    let eligible: Vec<u64> = (0..)
        .map(|i| base + i * cluster)
        .take_while(|&c| c + 512 <= win_end)
        .filter(|&c| {
            let data = &win[(c - base) as usize..];
            !alloc.is_some_and(|m| m.is_used(c))
                && !is_sector_zero(&data[..512])
                && !starts_with_known_signature(&data[..data.len().min(cluster as usize)])
        })
        .collect();

    let mut pairs = 0u64;
    let mut crc_budget = CRC_BUDGET;
    for cand in &cands {
        let a_len = cand.a_len;
        let first_idx = eligible.partition_point(|&c| c <= cand.boundary);
        for &c in &eligible[first_idx..] {
            pairs += 1;
            if pairs > MAX_PAIRS {
                return None;
            }
            let cw = (c - base) as usize;
            // Chunk header: all in the first fragment, or completed from the
            // continuation.
            let mut hdr = raw;
            if a_len < 8 {
                let Some(rest) = win.get(cw..cw + 8 - a_len) else {
                    continue;
                };
                hdr[a_len..].copy_from_slice(rest);
            }
            let len = u64::from(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
            if !hdr[4..8].iter().all(|b| b.is_ascii_alphabetic()) || len > MAX_CARVE_IMAGE {
                continue;
            }
            let t = 12 + len as usize; // whole chunk
            if a_len + 4 > t {
                continue;
            }
            let r = t - a_len; // chunk bytes held by the continuation
            let cont_end = cw + r;
            // The next chunk must start right after this one.
            let is_end = &hdr[4..8] == b"IEND" && len == 0;
            if !is_end {
                let Some(nh) = win.get(cont_end..cont_end + 8) else {
                    continue;
                };
                let nlen = u32::from_be_bytes([nh[0], nh[1], nh[2], nh[3]]);
                if u64::from(nlen) > MAX_CARVE_IMAGE
                    || !KNOWN_TAGS.iter().any(|t| t[..] == nh[4..8])
                {
                    continue;
                }
            }
            let Some(cont) = win.get(cw..cont_end) else {
                continue;
            };
            let covered = &cont[4usize.saturating_sub(a_len)..r - 4];
            if crc_budget < covered.len() as u64 {
                return None;
            }
            crc_budget -= covered.len() as u64;
            let mut h = cand.hasher.clone();
            h.update(covered);
            let stored = &cont[r - 4..];
            if h.finalize() != u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]) {
                continue;
            }
            let first_len = cand.boundary - start;
            let mut second_len = r as u64;
            if !is_end {
                match walk_to_iend(dev, c + second_len, total, first_len + second_len) {
                    Some(rest) => second_len += rest,
                    None => continue,
                }
            }
            return Some((first_len, c, first_len + second_len));
        }
    }
    None
}

fn raw_hdr_from(dev: &dyn BlockDevice, at: u64) -> Option<[u8; 8]> {
    let h = dev.read_at(at, 8).ok()?;
    h.get(..8)?.try_into().ok()
}

/// Sizes the PNG at `start`; a file broken inside one chunk is reassembled from
/// two fragments when the continuation can be found. `cluster` is the file
/// system's cluster size (4096 when unknown).
pub(super) fn carve_png(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&AllocMap>,
) -> PngCarve {
    let Ok(hdr) = dev.read_at(start, 33) else {
        return PngCarve::Unknown;
    };
    if hdr.len() < 33 || &hdr[0..8] != b"\x89PNG\r\n\x1a\n" || &hdr[12..16] != b"IHDR" {
        return PngCarve::Unknown;
    }
    let cluster = cluster.max(512);
    let mut pos = 8u64;
    for _ in 0..MAX_CHUNKS {
        if pos > MAX_CARVE_IMAGE {
            return PngCarve::Unknown;
        }
        let at = start + pos;
        let (raw, broken) = match scan_chunk(dev, at, total, Some((start, cluster))) {
            Ok(ch) if ch.crc_ok => {
                pos += 12 + ch.len;
                if pos > MAX_CARVE_IMAGE {
                    return PngCarve::Unknown;
                }
                if &ch.tag == b"IEND" && ch.len == 0 {
                    return PngCarve::Whole(pos);
                }
                continue;
            }
            Ok(ch) => match raw_hdr_from(dev, at) {
                Some(raw) => (raw, Some(ch)),
                None => return PngCarve::Unknown,
            },
            Err(Bad::Header(raw)) => (raw, None),
            Err(Bad::Io) => return PngCarve::Unknown,
        };
        return match find_second(dev, start, total, cluster, alloc, at, raw, broken) {
            Some((first_len, second_off, size)) => PngCarve::Fragmented {
                first_len,
                second_off,
                size,
            },
            None => PngCarve::Unknown,
        };
    }
    PngCarve::Unknown
}

#[cfg(test)]
mod tests;
