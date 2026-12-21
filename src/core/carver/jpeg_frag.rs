//! Fragmented-JPEG recovery for the deep scan.
//!
//! A JPEG is first decoded (Huffman level only, no pixels) straight from its SOI.
//! A file that is stored in one piece decodes cleanly to its EOI and is carved
//! as usual. When the decode breaks (a fragmented file: the first part ends at
//! a cluster boundary and the rest continues somewhere later), the decoder
//! state at the last cluster boundaries before the break is kept, and the
//! clusters that follow on the disk are tried as the continuation: the right
//! one decodes validly from exactly that state and reaches the EOI with the
//! right number of MCUs. The result is a two-run file (fragment 1 + fragment 2).
//!
//! Only baseline / extended-sequential Huffman JPEGs with one interleaved scan
//! (or a single component) are decoded; everything else (progressive, arithmetic,
//! multi-scan) is reported as [`JpegCarve::Unknown`] and left to the plain
//! marker walk. The search is bounded: a window after the break, a handful of
//! candidate break points and a cap on full continuation attempts.

use std::collections::VecDeque;

use super::{is_sector_zero, MAX_CARVE_IMAGE};
use crate::core::device::BlockDevice;
use crate::core::freespace::AllocMap;

/// How far after the break the continuation is searched for.
const FRAG_WINDOW: u64 = 32 << 20;
/// Cluster boundaries tried as the break point, counted back from the one the
/// decode failed in: data of another file (same Huffman tables) can decode
/// "validly" for many clusters before it finally fails.
const BREAK_CANDIDATES: u64 = 24;
/// Candidate clusters are first decoded for this many bytes (most fail there).
const PROBE_LEN: usize = 192;
/// Candidate clusters that decode cleanly for a whole cluster are followed
/// towards the end of the file; at most this many bytes are decoded that way
/// per JPEG (the cost of a search that finds nothing).
const FOLLOW_BUDGET: u64 = 64 << 20;
const READ_CHUNK: usize = 256 * 1024;
/// Entropy-coded data never holds this many 0x00 bytes in a row; zero-filled
/// (unwritten) clusters otherwise decode as endless "valid" flat blocks.
const ZERO_RUN_LIMIT: u32 = 32;
/// Header (everything before the scan data) longer than this is not parsed.
const MAX_HEADER: u64 = 1 << 20;
/// Quantised DC values of valid 8-bit data stay far below this; garbage drifts out.
const MAX_DC: i32 = 8191;
/// Snapshots kept per decode (older cluster boundaries are not needed).
const RING: usize = BREAK_CANDIDATES as usize + 2;

/// Outcome of [`carve_jpeg`].
pub(super) enum JpegCarve {
    /// Contiguous file of this size, decoded cleanly up to its EOI.
    Whole(u64),
    /// First `first_len` bytes at the start offset, the rest in the pieces
    /// `rest` as `(offset, length)`, in order.
    Fragmented {
        first_len: u64,
        rest: Vec<(u64, u64)>,
        size: u64,
    },
    /// Not decodable here (progressive, odd header, truncated, no continuation
    /// found): the caller falls back to the plain marker walk.
    Unknown,
}

// ---------------------------------------------------------------- Huffman

struct Huff {
    /// Codes of up to 9 bits: `len << 8 | symbol`, 0 = longer code.
    lut: [u16; 512],
    mincode: [i32; 17],
    maxcode: [i32; 17],
    valptr: [i32; 17],
    vals: Vec<u8>,
}

impl Huff {
    fn new(counts: &[u8], vals: &[u8]) -> Option<Huff> {
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if counts.len() != 16 || total == 0 || total > 256 || vals.len() != total {
            return None;
        }
        let mut h = Huff {
            lut: [0; 512],
            mincode: [0; 17],
            maxcode: [-1; 17],
            valptr: [0; 17],
            vals: vals.to_vec(),
        };
        let mut code = 0i32;
        let mut k = 0usize;
        for len in 1..=16usize {
            let n = usize::from(counts[len - 1]);
            h.valptr[len] = k as i32;
            h.mincode[len] = code;
            for _ in 0..n {
                if code >= (1 << len) {
                    return None;
                }
                if len <= 9 {
                    let first = (code as usize) << (9 - len);
                    let entry = ((len as u16) << 8) | u16::from(vals[k]);
                    h.lut[first..first + (1 << (9 - len))].fill(entry);
                }
                code += 1;
                k += 1;
            }
            h.maxcode[len] = if n > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        Some(h)
    }
}

// ---------------------------------------------------------------- Header

struct Scan {
    td: usize,
    ta: usize,
}

struct Jpeg {
    scans: Vec<Scan>,
    /// Component (position in `scans`) of every block of one MCU, in order.
    blocks: Vec<u8>,
    mcus: u64,
    restart_interval: u64,
    dc: [Option<Huff>; 4],
    ac: [Option<Huff>; 4],
    /// Device offset of the first entropy-coded byte.
    scan_start: u64,
}

/// Cached reads of the header segments.
struct HeaderReader<'a> {
    dev: &'a dyn BlockDevice,
    base: u64,
    buf: Vec<u8>,
}

impl HeaderReader<'_> {
    fn get(&mut self, at: u64, len: usize) -> Option<&[u8]> {
        let cached = at >= self.base && at + len as u64 <= self.base + self.buf.len() as u64;
        if !cached {
            self.buf = self.dev.read_at(at, len.max(32 * 1024)).ok()?;
            self.base = at;
        }
        let rel = (at - self.base) as usize;
        self.buf.get(rel..rel + len)
    }
}

fn be16(b: &[u8]) -> u64 {
    u64::from(u16::from_be_bytes([b[0], b[1]]))
}

struct Sof {
    width: u64,
    height: u64,
    /// (component id, horizontal, vertical sampling factor)
    comps: Vec<(u8, u64, u64)>,
}

fn parse_sof(body: &[u8]) -> Option<Sof> {
    if body.len() < 6 || body[0] != 8 {
        return None;
    }
    let (height, width) = (be16(&body[1..3]), be16(&body[3..5]));
    let nf = usize::from(body[5]);
    if height == 0 || width == 0 || !matches!(nf, 1 | 3 | 4) || body.len() != 6 + 3 * nf {
        return None;
    }
    let mut comps = Vec::new();
    for c in body[6..].chunks(3) {
        let (h, v) = (u64::from(c[1] >> 4), u64::from(c[1] & 15));
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
            return None;
        }
        comps.push((c[0], h, v));
    }
    Some(Sof {
        width,
        height,
        comps,
    })
}

/// Walks the segments from SOI up to the SOS of a supported JPEG.
fn parse_header(dev: &dyn BlockDevice, start: u64) -> Option<Jpeg> {
    let mut rd = HeaderReader {
        dev,
        base: start,
        buf: Vec::new(),
    };
    if rd.get(start, 3)? != [0xFF, 0xD8, 0xFF] {
        return None;
    }
    let mut pos = start + 2;
    let mut sof: Option<Sof> = None;
    let mut dc: [Option<Huff>; 4] = std::array::from_fn(|_| None);
    let mut ac: [Option<Huff>; 4] = std::array::from_fn(|_| None);
    let mut restart_interval = 0u64;
    for _ in 0..256 {
        if pos - start > MAX_HEADER {
            return None;
        }
        if rd.get(pos, 1)?[0] != 0xFF {
            return None;
        }
        let mut p = pos + 1;
        let marker = loop {
            let b = rd.get(p, 1)?[0];
            p += 1;
            if b != 0xFF {
                break b;
            }
            if p - pos > 64 {
                return None;
            }
        };
        // No length field / not valid before SOS.
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            return None;
        }
        let len = be16(rd.get(p, 2)?);
        if len < 2 {
            return None;
        }
        let body_at = p + 2;
        let body_len = (len - 2) as usize;
        let seg_end = p + len;
        match marker {
            0xC0 | 0xC1 => {
                if sof.is_some() {
                    return None;
                }
                sof = Some(parse_sof(rd.get(body_at, body_len)?)?);
            }
            // Progressive, lossless, arithmetic, hierarchical: not decoded here.
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xC4 => {
                let body = rd.get(body_at, body_len)?.to_vec();
                let mut i = 0usize;
                while i < body.len() {
                    let (class, id) = (body[i] >> 4, usize::from(body[i] & 15));
                    let counts = body.get(i + 1..i + 17)?;
                    let n: usize = counts.iter().map(|&c| usize::from(c)).sum();
                    let vals = body.get(i + 17..i + 17 + n)?;
                    if class > 1 || id > 3 {
                        return None;
                    }
                    let table = Some(Huff::new(counts, vals)?);
                    if class == 0 {
                        dc[id] = table;
                    } else {
                        ac[id] = table;
                    }
                    i += 17 + n;
                }
            }
            0xDD => {
                let body = rd.get(body_at, body_len)?;
                if body.len() != 2 {
                    return None;
                }
                restart_interval = be16(body);
            }
            0xDA => {
                let body = rd.get(body_at, body_len)?.to_vec();
                return build_jpeg(sof?, &body, restart_interval, dc, ac, seg_end);
            }
            _ => {}
        }
        pos = seg_end;
    }
    None
}

fn build_jpeg(
    sof: Sof,
    sos: &[u8],
    restart_interval: u64,
    dc: [Option<Huff>; 4],
    ac: [Option<Huff>; 4],
    scan_start: u64,
) -> Option<Jpeg> {
    let ns = usize::from(*sos.first()?);
    if ns != sof.comps.len() || sos.len() != 1 + 2 * ns + 3 {
        return None;
    }
    // Baseline / sequential: the whole spectrum, no successive approximation.
    if sos[1 + 2 * ns..] != [0, 63, 0] {
        return None;
    }
    let mut scans = Vec::new();
    let mut order = Vec::new(); // index into sof.comps, in scan order
    for i in 0..ns {
        let (cs, tables) = (sos[1 + 2 * i], sos[2 + 2 * i]);
        let ci = sof.comps.iter().position(|c| c.0 == cs)?;
        if order.contains(&ci) {
            return None;
        }
        order.push(ci);
        let (td, ta) = (usize::from(tables >> 4), usize::from(tables & 15));
        if td > 3 || ta > 3 || dc[td].is_none() || ac[ta].is_none() {
            return None;
        }
        scans.push(Scan { td, ta });
    }
    let mut blocks = Vec::new();
    let mcus = if ns == 1 {
        blocks.push(0);
        sof.width.div_ceil(8) * sof.height.div_ceil(8)
    } else {
        let hmax = sof.comps.iter().map(|c| c.1).max()?;
        let vmax = sof.comps.iter().map(|c| c.2).max()?;
        for (si, &ci) in order.iter().enumerate() {
            let (_, h, v) = sof.comps[ci];
            for _ in 0..h * v {
                blocks.push(si as u8);
            }
        }
        if blocks.len() > 10 {
            return None;
        }
        sof.width.div_ceil(8 * hmax) * sof.height.div_ceil(8 * vmax)
    };
    Some(Jpeg {
        scans,
        blocks,
        mcus,
        restart_interval,
        dc,
        ac,
        scan_start,
    })
}

// ---------------------------------------------------------------- Decoder

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Blocks,
    Restart,
    End,
}

enum Fail {
    /// The supplied data ended mid-unit; feed more.
    Need,
    Invalid,
    Unsupported,
}

type Res<T> = Result<T, Fail>;

/// Everything needed to resume decoding at the start of a block. `pos` is the
/// next unread byte of the buffer it is used with.
#[derive(Clone)]
struct DecState {
    pos: usize,
    bits: u64,
    cnt: u32,
    /// Marker found ahead (at `pos`, not consumed): the entropy data ended.
    marker: Option<u8>,
    zero_run: u32,
    bad: bool,
    mcu: u64,
    blk: usize,
    pred: [i32; 4],
    rst: u8,
    phase: Phase,
}

impl DecState {
    fn new() -> Self {
        DecState {
            pos: 0,
            bits: 0,
            cnt: 0,
            marker: None,
            zero_run: 0,
            bad: false,
            mcu: 0,
            blk: 0,
            pred: [0; 4],
            rst: 0,
            phase: Phase::Blocks,
        }
    }

    /// Loads bytes (undoing 0xFF 0x00 stuffing) up to a marker or the buffer end.
    fn fill(&mut self, buf: &[u8]) {
        while self.cnt <= 48 && self.marker.is_none() && !self.bad {
            let Some(&b) = buf.get(self.pos) else { return };
            if b == 0xFF {
                let Some(&n) = buf.get(self.pos + 1) else {
                    return;
                };
                match n {
                    0x00 => {
                        self.pos += 2;
                        self.zero_run = 0;
                        self.bits = (self.bits << 8) | 0xFF;
                        self.cnt += 8;
                    }
                    0xFF => self.pos += 1, // fill byte before a marker
                    m => self.marker = Some(m),
                }
            } else {
                self.pos += 1;
                if b == 0 {
                    self.zero_run += 1;
                    if self.zero_run >= ZERO_RUN_LIMIT {
                        self.bad = true;
                    }
                } else {
                    self.zero_run = 0;
                }
                self.bits = (self.bits << 8) | u64::from(b);
                self.cnt += 8;
            }
        }
    }

    /// Error for "not enough bits": a marker ahead means the data really ended.
    fn short(&self) -> Fail {
        if self.marker.is_some() || self.bad {
            Fail::Invalid
        } else {
            Fail::Need
        }
    }

    fn sym(&mut self, h: &Huff, buf: &[u8]) -> Res<u8> {
        self.fill(buf);
        if self.bad {
            return Err(Fail::Invalid);
        }
        let peek = if self.cnt >= 16 {
            (self.bits >> (self.cnt - 16)) as u32 & 0xFFFF
        } else {
            (self.bits << (16 - self.cnt)) as u32 & 0xFFFF
        };
        let e = h.lut[(peek >> 7) as usize];
        let (len, sym) = if e != 0 {
            (u32::from(e >> 8), (e & 0xFF) as u8)
        } else {
            let mut found = None;
            for len in 10..=16usize {
                let c = (peek >> (16 - len)) as i32;
                if c <= h.maxcode[len] && c >= h.mincode[len] {
                    let idx = (h.valptr[len] + c - h.mincode[len]) as usize;
                    found = h.vals.get(idx).map(|&s| (len as u32, s));
                    break;
                }
            }
            found.ok_or(Fail::Invalid)?
        };
        if len > self.cnt {
            return Err(self.short());
        }
        self.cnt -= len;
        Ok(sym)
    }

    /// Reads `n` (<= 16) bits as a JPEG signed value.
    fn receive(&mut self, n: u32, buf: &[u8]) -> Res<i32> {
        if n == 0 {
            return Ok(0);
        }
        self.fill(buf);
        if self.bad {
            return Err(Fail::Invalid);
        }
        if self.cnt < n {
            return Err(self.short());
        }
        let v = ((self.bits >> (self.cnt - n)) & ((1 << n) - 1)) as i32;
        self.cnt -= n;
        Ok(if v < (1 << (n - 1)) {
            v - (1 << n) + 1
        } else {
            v
        })
    }

    /// Drops the padding bits and consumes the marker that ends the entropy data.
    fn take_marker(&mut self, buf: &[u8]) -> Res<u8> {
        if self.bad || self.cnt >= 8 {
            return Err(Fail::Invalid);
        }
        self.cnt = 0;
        self.bits = 0;
        if let Some(m) = self.marker.take() {
            self.pos += 2;
            self.zero_run = 0;
            return Ok(m);
        }
        let mut p = self.pos;
        loop {
            match (buf.get(p), buf.get(p + 1)) {
                (None, _) | (Some(0xFF), None) => return Err(Fail::Need),
                (Some(0xFF), Some(0xFF)) => p += 1,
                (Some(0xFF), Some(0x00)) => return Err(Fail::Invalid),
                (Some(0xFF), Some(&m)) => {
                    self.pos = p + 2;
                    self.zero_run = 0;
                    return Ok(m);
                }
                _ => return Err(Fail::Invalid),
            }
        }
    }
}

impl Jpeg {
    /// Decodes one unit (a block, a restart marker, or the end). `Ok(Some(end))`
    /// when the EOI was consumed: `end` is the buffer index after it.
    fn step(&self, st: &mut DecState, buf: &[u8]) -> Res<Option<usize>> {
        match st.phase {
            Phase::Blocks => {
                self.block(st, buf)?;
                Ok(None)
            }
            Phase::Restart => {
                if st.take_marker(buf)? != 0xD0 + st.rst {
                    return Err(Fail::Invalid);
                }
                st.rst = (st.rst + 1) & 7;
                st.pred = [0; 4];
                st.phase = Phase::Blocks;
                Ok(None)
            }
            Phase::End => match st.take_marker(buf)? {
                0xD9 => Ok(Some(st.pos)),
                _ => Err(Fail::Unsupported),
            },
        }
    }

    fn block(&self, st: &mut DecState, buf: &[u8]) -> Res<()> {
        let ci = usize::from(self.blocks[st.blk]);
        let sc = &self.scans[ci];
        let (Some(dc), Some(ac)) = (&self.dc[sc.td], &self.ac[sc.ta]) else {
            return Err(Fail::Unsupported);
        };
        let cat = st.sym(dc, buf)?;
        if cat > 11 {
            return Err(Fail::Invalid);
        }
        let pred = st.pred[ci] + st.receive(u32::from(cat), buf)?;
        if pred.abs() > MAX_DC {
            return Err(Fail::Invalid);
        }
        st.pred[ci] = pred;
        let mut k = 1usize;
        while k < 64 {
            let rs = st.sym(ac, buf)?;
            let (run, size) = (usize::from(rs >> 4), u32::from(rs & 15));
            if size == 0 {
                if run != 15 {
                    break; // end of block
                }
                k += 16;
                if k > 64 {
                    return Err(Fail::Invalid);
                }
                continue;
            }
            k += run;
            if k > 63 || size > 10 {
                return Err(Fail::Invalid);
            }
            st.receive(size, buf)?;
            k += 1;
        }
        st.blk += 1;
        if st.blk == self.blocks.len() {
            st.blk = 0;
            st.mcu += 1;
            if st.mcu >= self.mcus {
                st.phase = Phase::End;
            } else if self.restart_interval > 0 && st.mcu.is_multiple_of(self.restart_interval) {
                st.phase = Phase::Restart;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- Stream

/// Decoder state at a cluster boundary: resuming from it with the bytes of a
/// candidate continuation re-creates the decode as if the file were contiguous.
#[derive(Clone)]
struct Snap {
    /// Device offset of the boundary (= end of the first fragment).
    boundary: u64,
    st: DecState,
    /// Bytes from `st.pos` up to the boundary.
    tail: Vec<u8>,
}

enum Step {
    Need,
    /// EOI consumed; payload is the stream length through it.
    Done(u64),
    Invalid,
    Unsupported,
}

struct Grid {
    next: u64,
    cluster: u64,
}

struct Stream<'a> {
    jpeg: &'a Jpeg,
    st: DecState,
    buf: Vec<u8>,
    /// Bytes dropped from the front of `buf`.
    dropped: u64,
    /// Device offset of stream byte 0.
    origin: u64,
    grid: Option<Grid>,
    ring: VecDeque<Snap>,
    /// State at the start of the unit that failed, and the fetch position then.
    fail: Option<(DecState, usize)>,
}

impl<'a> Stream<'a> {
    fn new(jpeg: &'a Jpeg, origin: u64, grid: Option<Grid>) -> Self {
        Stream {
            jpeg,
            st: DecState::new(),
            buf: Vec::new(),
            dropped: 0,
            origin,
            grid,
            ring: VecDeque::new(),
            fail: None,
        }
    }

    /// A stream that continues a snapshot (its tail is the buffer so far).
    fn resume(jpeg: &'a Jpeg, snap: &Snap) -> Self {
        let mut s = Stream::new(jpeg, 0, None);
        s.st = snap.st.clone();
        s.buf = snap.tail.clone();
        s
    }

    fn feed(&mut self, chunk: &[u8]) -> Step {
        self.buf.extend_from_slice(chunk);
        loop {
            let s0 = self.st.clone();
            match self.jpeg.step(&mut self.st, &self.buf) {
                Ok(None) => self.snapshot(&s0),
                Ok(Some(end)) => return Step::Done(self.dropped + end as u64),
                Err(Fail::Need) => {
                    self.st = s0;
                    self.buf.drain(..self.st.pos);
                    self.dropped += self.st.pos as u64;
                    self.st.pos = 0;
                    return Step::Need;
                }
                Err(Fail::Invalid) => {
                    self.fail = Some((s0, self.st.pos));
                    return Step::Invalid;
                }
                Err(Fail::Unsupported) => return Step::Unsupported,
            }
        }
    }

    /// Stream index of the byte the decode failed at, if it did.
    fn fail_index(&self) -> Option<u64> {
        self.fail.as_ref().map(|&(_, at)| self.dropped + at as u64)
    }

    /// Called after a unit starting in `s0` completed: records the state for
    /// every cluster boundary this unit crossed.
    fn snapshot(&mut self, s0: &DecState) {
        let base = self.origin + self.dropped;
        while let Some(g) = &mut self.grid {
            let b = g.next;
            let Some(b_idx) = b.checked_sub(base).map(|i| i as usize) else {
                g.next += g.cluster;
                continue;
            };
            if self.st.pos <= b_idx {
                break;
            }
            g.next += g.cluster;
            if s0.pos > b_idx || b_idx > self.buf.len() {
                continue;
            }
            let mut st = s0.clone();
            let tail = self.buf[s0.pos..b_idx].to_vec();
            st.pos = 0;
            if self.ring.len() == RING {
                self.ring.pop_front();
            }
            self.ring.push_back(Snap {
                boundary: b,
                st,
                tail,
            });
        }
    }
}

// ---------------------------------------------------------------- Search

/// Entropy data never starts a cluster with a file signature, so such clusters
/// belong to another file.
pub(super) fn starts_with_known_signature(c: &[u8]) -> bool {
    const MAGIC: &[&[u8]] = &[
        b"\xFF\xD8\xFF",
        b"\x89PNG\r\n\x1a\n",
        b"GIF87a",
        b"GIF89a",
        b"RIFF",
        b"%PDF-",
        b"PK\x03\x04",
        b"7z\xBC\xAF\x27\x1C",
        b"Rar!\x1A\x07",
        b"\x1A\x45\xDF\xA3",
        b"ID3",
        b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1",
        b"SQLite format 3\0",
        b"OggS",
        b"fLaC",
        b"8BPS",
        b"FLV\x01",
        b"MThd",
        b"{\\rtf1",
        b"II*\x00",
        b"MM\x00*",
    ];
    MAGIC.iter().any(|m| c.starts_with(m)) || (c.len() >= 8 && &c[4..8] == b"ftyp")
}

/// Follows a continuation to the EOI: `at` is the device offset after the
/// bytes already fed. Reads at most `limit` bytes and charges them to `budget`.
/// Returns the stream length through the EOI.
fn follow_to_eoi(
    dev: &dyn BlockDevice,
    s: &mut Stream,
    mut at: u64,
    total: u64,
    mut limit: u64,
    budget: &mut u64,
) -> Option<u64> {
    // Small reads first: most wrong continuations break within a few clusters.
    let mut step = 16 * 1024;
    while limit > 0 && *budget > 0 && at < total {
        let n = step.min((total - at) as usize);
        step = (step * 2).min(READ_CHUNK);
        let chunk = dev.read_at(at, n).ok()?;
        if chunk.is_empty() {
            return None;
        }
        at += chunk.len() as u64;
        limit = limit.saturating_sub(chunk.len() as u64);
        *budget = budget.saturating_sub(chunk.len() as u64);
        match s.feed(&chunk) {
            Step::Done(end) => return Some(end),
            Step::Need => {}
            _ => return None,
        }
    }
    None
}

/// How far a search looks.
struct Deep {
    /// Reading candidate data costs budget too.
    charge_reads: bool,
    /// Bytes after a break where the next piece is looked for.
    window: u64,
    /// Cluster boundaries before a failure where the piece may end.
    breaks: u64,
    /// Breaks that may still be searched from.
    searches: std::cell::Cell<u32>,
}

/// A possible middle piece: its offset, the length of the piece before it,
/// and the decode that went on through it.
type Middle<'a> = (u64, u64, Stream<'a>);

/// Whether `data` can start a piece of entropy-coded data: up to an EOI, a
/// 0xFF byte is only ever followed by a stuffed zero, a fill byte or a restart
/// marker. Other data has some other marker within a cluster nearly always.
fn may_be_entropy_data(data: &[u8]) -> bool {
    let mut i = 0;
    while let Some(p) = data[i..].iter().position(|&b| b == 0xFF) {
        i += p + 1;
        match data.get(i) {
            None | Some(0x00 | 0xFF | 0xD0..=0xD7) => {}
            Some(0xD9) => return true,
            Some(_) => return false,
        }
    }
    true
}

/// Pieces a JPEG is joined from at most: a big photo written to a nearly full
/// card can be split more than once.
const MAX_PIECES: usize = 4;
/// Breaks searched from, in all, when looking for three or more pieces.
const MAX_DEEP_SEARCHES: u32 = 64;
/// Possible middle pieces followed from one break.
const MAX_MIDDLES: usize = 12;

/// A stream that continues `snap` with the data at device offset `off`, and
/// keeps snapshots at that piece's cluster boundaries so it can break again.
fn resume_at<'a>(jpeg: &'a Jpeg, snap: &Snap, off: u64, cluster: u64) -> Stream<'a> {
    let mut s = Stream::resume(jpeg, snap);
    s.origin = off.saturating_sub(snap.tail.len() as u64);
    s.grid = Some(Grid {
        next: off + cluster,
        cluster,
    });
    s
}

/// Where the rest of a JPEG is, after `broken` (which decoded the piece that
/// starts at `piece_start`) failed. `start` is the file's start and `before`
/// the bytes of it in earlier pieces. Returns the length of the broken piece
/// up to its end and the later pieces as `(offset, length)`.
#[allow(clippy::too_many_arguments)]
fn find_rest<'a>(
    dev: &dyn BlockDevice,
    jpeg: &'a Jpeg,
    broken: &Stream,
    start: u64,
    piece_start: u64,
    before: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&AllocMap>,
    budget: &mut u64,
    pieces_left: usize,
    deep: &Deep,
    mut keep: Option<&mut Vec<Middle<'a>>>,
) -> Option<(u64, Vec<(u64, u64)>)> {
    if pieces_left == 0 || deep.searches.get() == 0 {
        return None;
    }
    deep.searches.set(deep.searches.get() - 1);
    let (s0, fail_idx) = broken.fail.as_ref()?;
    let base = broken.origin + broken.dropped;
    let fail_abs = base + *fail_idx as u64;
    let top = start + (fail_abs.checked_sub(start)?) / cluster * cluster;
    let floor = piece_start.max(jpeg.scan_start);

    // Candidate ends of this piece, nearest to the failure first.
    let mut snaps: Vec<Snap> = Vec::new();
    for j in 0..deep.breaks {
        let Some(b) = top.checked_sub(j * cluster) else {
            break;
        };
        if b <= floor {
            break;
        }
        // Boundaries before the data still buffered come from the ring.
        let b_idx = b.checked_sub(base).map(|i| i as usize);
        if let Some(b_idx) = b_idx.filter(|&i| i >= s0.pos && i <= broken.buf.len()) {
            let mut st = s0.clone();
            let tail = broken.buf[s0.pos..b_idx].to_vec();
            st.pos = 0;
            snaps.push(Snap {
                boundary: b,
                st,
                tail,
            });
        } else if let Some(sn) = broken.ring.iter().find(|s| s.boundary == b) {
            snaps.push(sn.clone());
        }
    }
    let (first, last) = (snaps.first()?.boundary, snaps.last()?.boundary);
    let window_end = first.saturating_add(deep.window).min(total);

    let chunk_len = cluster * ((1 << 20) / cluster).max(1);
    // Clusters inside data that an earlier candidate decoded "validly" up to a
    // failure belong to the same other file: not worth following again.
    let mut skip_until = 0u64;
    // Continuations that decode a whole cluster or more and then break: maybe
    // a middle piece, followed once no candidate finishes the file here.
    let mut middles: Vec<Middle> = Vec::new();
    let mut c = last + cluster;
    while c + 512 <= window_end {
        let want = chunk_len.min(window_end - c) as usize;
        if deep.charge_reads {
            *budget = budget.checked_sub(want as u64)?;
        }
        let chunk = dev.read_at(c, want).ok()?;
        if chunk.is_empty() {
            return None;
        }
        for (i, data) in chunk.chunks(cluster as usize).enumerate() {
            let off = c + i as u64 * cluster;
            if data.len() < 512
                || off < skip_until
                || alloc.is_some_and(|m| m.is_used(off))
                || is_sector_zero(&data[..512])
                || starts_with_known_signature(data)
                || !may_be_entropy_data(data)
            {
                continue;
            }
            for snap in snaps.iter().filter(|s| s.boundary < off) {
                let mut s = resume_at(jpeg, snap, off, cluster);
                let probe = data.len().min(PROBE_LEN);
                let first = match s.feed(&data[..probe]) {
                    Step::Need if probe < data.len() => s.feed(&data[probe..]),
                    r => r,
                };
                let here = snap.boundary - piece_start;
                let tail = snap.tail.len() as u64;
                let end = match first {
                    Step::Done(end) => Some(end),
                    Step::Need => {
                        if *budget < data.len() as u64 {
                            return None;
                        }
                        *budget -= data.len() as u64;
                        let limit = MAX_CARVE_IMAGE.saturating_sub(before + here);
                        let at = off + data.len() as u64;
                        let end = follow_to_eoi(dev, &mut s, at, total, limit, budget);
                        if end.is_none() {
                            let failed_at = s.fail_index().map(|f| s.origin + f);
                            if let Some(f) = failed_at {
                                // Not the cluster it broke in: the next piece
                                // of this file may start right there.
                                skip_until = skip_until.max(off + (f - off) / cluster * cluster);
                                // Broken again after a whole cluster of valid
                                // data: this may be a middle piece. Clusters
                                // of this same piece decode on to the very
                                // place it broke, so those are not.
                                let same_piece = off < fail_abs && f.abs_diff(fail_abs) < cluster;
                                let list = keep.as_deref_mut().unwrap_or(&mut middles);
                                if (pieces_left > 1 || list.capacity() > 0)
                                    && f >= off + cluster
                                    && !same_piece
                                    && !list.iter().any(|m| m.0 == off && m.1 == here)
                                    && list.len() < MAX_MIDDLES
                                {
                                    list.push((off, here, s));
                                }
                            }
                            None
                        } else {
                            end
                        }
                    }
                    _ => None,
                };
                if let Some(len) = end.and_then(|e| e.checked_sub(tail)).filter(|&l| l > 0) {
                    return Some((here, vec![(off, len)]));
                }
            }
        }
        c += chunk.len() as u64;
    }
    for (off, here, s) in middles {
        if let Some((len, mut more)) = find_rest(
            dev,
            jpeg,
            &s,
            start,
            off,
            before + here,
            total,
            cluster,
            alloc,
            budget,
            pieces_left - 1,
            deep,
            None,
        ) {
            more.insert(0, (off, len));
            return Some((here, more));
        }
    }
    None
}

/// Sizes the JPEG at `start`; a file whose data breaks at a cluster boundary is
/// reassembled from two fragments when the continuation can be found.
/// `cluster` is the file system's cluster size (4096 when unknown).
pub(super) fn carve_jpeg(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
    cluster: u64,
    alloc: Option<&AllocMap>,
) -> JpegCarve {
    let Some(jpeg) = parse_header(dev, start) else {
        return JpegCarve::Unknown;
    };
    let cluster = cluster.max(512);
    let grid = Grid {
        next: start + ((jpeg.scan_start - start) / cluster + 1) * cluster,
        cluster,
    };
    let mut s = Stream::new(&jpeg, jpeg.scan_start, Some(grid));
    let mut at = jpeg.scan_start;
    loop {
        if at - start > MAX_CARVE_IMAGE || at >= total {
            return JpegCarve::Unknown;
        }
        let n = READ_CHUNK.min((total - at) as usize);
        let Ok(chunk) = dev.read_at(at, n) else {
            return JpegCarve::Unknown;
        };
        if chunk.is_empty() {
            return JpegCarve::Unknown;
        }
        at += chunk.len() as u64;
        match s.feed(&chunk) {
            Step::Done(end) => return JpegCarve::Whole(jpeg.scan_start - start + end),
            Step::Need => {}
            Step::Invalid => break,
            Step::Unsupported => return JpegCarve::Unknown,
        }
    }
    // Two pieces first, as most fragmented files are. Then, from the data
    // that went on from the break for a cluster or more, one more piece at a
    // time: Huffman data falls back in step after a skipped cluster, so wrong
    // middle pieces decode "validly" too, and a search that may use fewer
    // pieces finishes the right file sooner. Those searches look nearer and
    // share a smaller budget that also pays for reading.
    let mut middles = Vec::with_capacity(MAX_MIDDLES);
    let mut deep = Deep {
        charge_reads: false,
        window: FRAG_WINDOW,
        breaks: BREAK_CANDIDATES,
        searches: std::cell::Cell::new(1),
    };
    let mut budget = FOLLOW_BUDGET;
    let found = find_rest(
        dev,
        &jpeg,
        &s,
        start,
        start,
        0,
        total,
        cluster,
        alloc,
        &mut budget,
        1,
        &deep,
        Some(&mut middles),
    )
    .or_else(|| {
        deep.charge_reads = false;
        deep.window = FRAG_WINDOW / 4;
        deep.breaks = BREAK_CANDIDATES;
        deep.searches.set(MAX_DEEP_SEARCHES);
        let mut budget = FOLLOW_BUDGET / 8;
        (1..MAX_PIECES - 1).find_map(|pieces| {
            middles.iter().find_map(|(off, here, m)| {
                let (len, mut more) = find_rest(
                    dev,
                    &jpeg,
                    m,
                    start,
                    *off,
                    *here,
                    total,
                    cluster,
                    alloc,
                    &mut budget,
                    pieces,
                    &deep,
                    None,
                )?;
                more.insert(0, (*off, len));
                Some((*here, more))
            })
        })
    });
    match found {
        Some((first_len, rest)) => JpegCarve::Fragmented {
            first_len,
            size: first_len + rest.iter().map(|r| r.1).sum::<u64>(),
            rest,
        },
        None => JpegCarve::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::carver::scan_carve;
    use crate::core::recover::read_entry_bytes;
    use crate::core::types::{FilePayload, RecoveredEntry};
    use std::io;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    const CL: usize = 4096;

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

    fn lcg(seed: &mut u32) -> u8 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 24) as u8
    }

    fn junk(seed: u32, n: usize) -> Vec<u8> {
        let mut s = seed;
        (0..n).map(|_| lcg(&mut s)).collect()
    }

    /// A real baseline JPEG (noisy, so it spans many clusters).
    fn noise_jpeg(seed: u32, w: u32, h: u32) -> Vec<u8> {
        let mut s = seed;
        let rgb: Vec<u8> = (0..w * h * 3).map(|_| lcg(&mut s)).collect();
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn put(disk: &mut [u8], at: usize, data: &[u8]) {
        disk[at..at + data.len()].copy_from_slice(data);
    }

    fn carve(disk: Vec<u8>) -> (Arc<dyn BlockDevice>, Vec<RecoveredEntry>) {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let (entries, _) = scan_carve(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        (dev, entries)
    }

    fn runs(e: &RecoveredEntry) -> Vec<(u64, u64)> {
        match &e.payload {
            FilePayload::Extents { runs, .. } => {
                runs.iter().map(|&(o, l)| (o.unwrap(), l)).collect()
            }
            _ => unreachable!(),
        }
    }

    fn content(dev: &Arc<dyn BlockDevice>, e: &RecoveredEntry) -> Vec<u8> {
        read_entry_bytes(dev.as_ref(), e, usize::MAX).unwrap()
    }

    #[test]
    fn contiguous_jpeg_is_carved_whole_and_unchanged() {
        let jpg = noise_jpeg(1, 192, 160);
        assert!(jpg.len() > 10 * CL);
        let mut disk = vec![0u8; 1 << 20];
        put(&mut disk, 2 * CL, &jpg);
        let (dev, entries) = carve(disk);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].size, jpg.len() as u64);
        assert_eq!(runs(&entries[0]), [(2 * CL as u64, jpg.len() as u64)]);
        assert_eq!(content(&dev, &entries[0]), jpg);
    }

    #[test]
    fn decoder_accepts_whole_file_and_rejects_a_cut() {
        let jpg = noise_jpeg(7, 96, 64);
        let mut disk = jpg.clone();
        disk.resize(jpg.len() + 100, 0);
        let dev = MemDev(disk);
        let total = dev.total_size();
        assert!(matches!(
            carve_jpeg(&dev, 0, total, CL as u64, None),
            JpegCarve::Whole(n) if n == jpg.len() as u64
        ));
        // Same file with the middle replaced by noise: broken, nothing to continue with.
        let mut cut = jpg.clone();
        let mid = cut.len() / 2;
        cut[mid..].copy_from_slice(&junk(3, jpg.len() - mid));
        let dev = MemDev(cut);
        let total = dev.total_size();
        assert!(matches!(
            carve_jpeg(&dev, 0, total, CL as u64, None),
            JpegCarve::Unknown
        ));
    }

    #[test]
    fn two_fragment_jpeg_is_reassembled_byte_identical() {
        let jpg = noise_jpeg(1, 192, 160);
        let other = noise_jpeg(2, 192, 160);
        assert!(jpg.len() > 10 * CL && other.len() > 10 * CL);
        let (first, rest) = jpg.split_at(4 * CL);

        let mut disk = vec![0u8; 2 << 20];
        put(&mut disk, 2 * CL, first);
        let b = 6 * CL; // end of fragment 1
                        // Gap: data of another JPEG, noise, zeros, more data of another JPEG.
        put(&mut disk, b, &other[3 * CL..4 * CL]);
        put(&mut disk, b + CL, &junk(5, CL));
        put(&mut disk, b + 3 * CL, &other[6 * CL..7 * CL]);
        put(&mut disk, 40 * CL, rest);
        // A complete, unrelated JPEG later on must still be found as its own file.
        put(&mut disk, 100 * CL, &other);

        let (dev, entries) = carve(disk);
        assert_eq!(
            entries.len(),
            2,
            "{:?}",
            entries.iter().map(runs).collect::<Vec<_>>()
        );
        let e = &entries[0];
        assert_eq!(e.ext, "jpg");
        assert_eq!(
            runs(e),
            [
                (2 * CL as u64, 4 * CL as u64),
                (40 * CL as u64, rest.len() as u64)
            ]
        );
        assert_eq!(e.size, jpg.len() as u64);
        assert_eq!(content(&dev, e), jpg);
        assert_eq!(runs(&entries[1]), [(100 * CL as u64, other.len() as u64)]);
        assert_eq!(content(&dev, &entries[1]), other);
    }

    #[test]
    fn fragment_end_not_on_cluster_start_of_garbage_is_still_found() {
        // The first fragment is followed directly by zeros, and the second one
        // lies far behind (many clusters of other data in between).
        let jpg = noise_jpeg(11, 160, 128);
        let (first, rest) = jpg.split_at(3 * CL);
        let mut disk = vec![0u8; 4 << 20];
        put(&mut disk, 8 * CL, first);
        for i in 0..400 {
            put(&mut disk, 11 * CL + i * CL, &junk(100 + i as u32, CL));
        }
        put(&mut disk, 700 * CL, rest);
        let (dev, entries) = carve(disk);
        assert_eq!(entries.len(), 1);
        assert_eq!(runs(&entries[0]).len(), 2);
        assert_eq!(content(&dev, &entries[0]), jpg);
    }

    #[test]
    fn jpeg_without_continuation_keeps_the_contiguous_carve() {
        let jpg = noise_jpeg(1, 192, 160);
        let (first, _) = jpg.split_at(4 * CL);
        let mut disk = vec![0u8; 1 << 20];
        put(&mut disk, 2 * CL, first);
        put(&mut disk, 6 * CL, &junk(9, 30 * CL));
        let (_, entries) = carve(disk);
        // Whatever the plain marker walk makes of it: never a two-run file.
        assert!(entries.iter().all(|e| runs(e).len() == 1));
    }

    #[test]
    fn every_split_point_and_gap_kind_is_recovered() {
        let jpg = noise_jpeg(11, 160, 128);
        let decoy = noise_jpeg(77, 200, 200);
        let clusters = jpg.len() / CL;
        assert!(clusters >= 6);
        // The header (about 600 bytes) must stay in the first fragment.
        for split in 1..clusters {
            let (a, b) = jpg.split_at(split * CL);
            for gap in 0..3 {
                let mut disk = vec![0u8; 1 << 20];
                put(&mut disk, 0, a);
                match gap {
                    0 => {} // zeros
                    1 => put(&mut disk, split * CL, &junk(split as u32, 20 * CL)),
                    _ => {
                        // Data of another JPEG with the same tables: decodes "validly".
                        for i in 0..20 {
                            let o = ((i + 2) * CL) % (decoy.len() - CL);
                            put(&mut disk, (split + i) * CL, &decoy[o..o + CL]);
                        }
                    }
                }
                put(&mut disk, 60 * CL, b);
                let dev = MemDev(disk);
                let total = dev.total_size();
                match carve_jpeg(&dev, 0, total, CL as u64, None) {
                    JpegCarve::Fragmented {
                        first_len,
                        rest,
                        size,
                    } => assert_eq!(
                        (first_len, rest, size),
                        (
                            (split * CL) as u64,
                            vec![((60 * CL) as u64, b.len() as u64)],
                            jpg.len() as u64
                        ),
                        "split {split}, gap {gap}"
                    ),
                    _ => panic!("not reassembled: split {split}, gap {gap}"),
                }
            }
        }
    }

    #[test]
    fn a_jpeg_in_several_pieces_is_joined() {
        // Split up to three times (some pieces a single cluster), the pieces
        // spread forwards with other data or zeros between them, or with the
        // end of another photo before the last one.
        let jpg = noise_jpeg(21, 320, 256);
        let decoy = noise_jpeg(22, 320, 256);
        let cases: [&[usize]; 6] = [
            &[3, 7],
            &[2, 3, 9],
            &[1, 2, 3],
            &[4, 8, 12],
            &[3, 7, 11],
            &[5, 10, 20],
        ];
        let mut bad = Vec::new();
        for cuts in cases {
            for (other_photo, shift) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
                let mut disk = vec![0u8; 8 << 20];
                let mut at = 4 * CL;
                let mut want = Vec::new();
                let mut from = 0;
                let ends = cuts
                    .iter()
                    .map(|c| c * CL)
                    .chain(std::iter::once(jpg.len()));
                for (n, end) in ends.enumerate() {
                    put(&mut disk, at, &jpg[from..end]);
                    want.push((at as u64, (end - from) as u64));
                    at += (end - from).div_ceil(CL) * CL;
                    if other_photo && n + 1 == cuts.len() {
                        // Its last clusters: data that decodes, then its EOI.
                        put(&mut disk, at, &decoy[decoy.len() - 4 * CL - CL / 2..]);
                    } else if (n + shift) % 2 == 0 {
                        put(&mut disk, at, &junk(n as u32 + 50, 5 * CL));
                    }
                    at += 5 * CL;
                    from = end;
                }
                let (dev, entries) = carve(disk);
                match entries.first() {
                    Some(e) if runs(e) == want && content(&dev, e) == jpg => {}
                    _ => bad.push((cuts, other_photo, shift)),
                }
            }
        }
        assert!(bad.is_empty(), "not joined: {bad:?}");
    }
}
