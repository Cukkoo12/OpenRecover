//! Puts MP4 / MOV videos back together when nothing says any more where their
//! pieces are, as on FAT32 after a folder was deleted.
//!
//! The video's own index (`moov`) lists where each frame starts in the file and
//! how long it is, and an H.264 or H.265 frame is a row of units that each
//! start with their length. The right cluster at the right place in the file
//! makes the lengths add up to the frame's size exactly; any other one doesn't.
//! That tells where a piece ends, and which cluster on the volume goes on with
//! the file. The volume is read in order, once for all videos together, from
//! where the first of them breaks off.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::device::BlockDevice;

/// The biggest index read.
const MAX_INDEX: u64 = 64 << 20;
/// How many places of a big video in one piece are checked before it counts as
/// whole. In others every frame is.
const CHECKS: usize = 256;
const BIG: u64 = 64 << 20;
/// How much is read at once while looking for pieces.
const CHUNK: u64 = 4 << 20;
/// Frames in a row that have to fit for a cluster to be taken.
const RUN: usize = 3;
/// How many places all over a video are looked for along the way, so that most
/// pieces are known after the volume was read once, in whatever order they lie.
const PROBES: usize = 64;
/// The least clusters between two of them.
const PROBE_GAP: usize = 8;
/// The most clusters a break can be in for its place to be worked out.
const MAX_CHOICES: usize = 4096;

/// The volume the videos were on.
pub struct Volume<'a> {
    pub dev: &'a dyn BlockDevice,
    /// The byte offset of cluster 2.
    pub base: u64,
    pub cluster: u64,
    pub count: u64,
    /// Whether any of the `len` bytes at an offset belongs to a newer file.
    pub in_use: &'a dyn Fn(u64, u64) -> bool,
    /// Clusters where files and folders are known to start.
    pub starts: &'a HashSet<u32>,
}

/// Where a video is.
pub struct Pieces {
    /// 0 for a part that would be off the volume.
    pub clusters: Vec<u32>,
    /// Everything that was checked fits, and it is sure where each piece ends.
    pub whole: bool,
}

/// Whether [`reassemble`] is worth trying on files with this extension.
pub fn is_video(ext: &str) -> bool {
    matches!(ext, "mp4" | "mov" | "m4v" | "3gp")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Codec {
    Avc,
    Hevc,
}

#[derive(Clone, Copy)]
struct Frame {
    at: u64,
    len: u32,
    codec: Codec,
}

impl Codec {
    /// Whether a unit can start with these two bytes.
    fn unit(self, b: [u8; 2]) -> bool {
        match self {
            Self::Avc => b[0] & 0x80 == 0 && b[0] & 0x1F != 0,
            // A temporal id is stored plus one.
            Self::Hevc => b[0] & 0x80 == 0 && b[1] & 0x07 != 0,
        }
    }
}

/// Small reads at scattered places, some of them close together.
struct Reader<'a> {
    dev: &'a dyn BlockDevice,
    at: u64,
    buf: Vec<u8>,
}

impl Reader<'_> {
    const WINDOW: u64 = 16 * 1024;

    fn read(&mut self, off: u64, out: &mut [u8]) -> bool {
        let mut done = 0;
        while done < out.len() {
            let o = off + done as u64;
            let start = o - o % Self::WINDOW;
            if self.buf.is_empty() || self.at != start {
                self.buf = self
                    .dev
                    .read_at(start, Self::WINDOW as usize)
                    .unwrap_or_default();
                self.at = start;
            }
            let Some(have) = self
                .buf
                .get((o - start) as usize..)
                .filter(|h| !h.is_empty())
            else {
                return false;
            };
            let n = have.len().min(out.len() - done);
            out[done..done + n].copy_from_slice(&have[..n]);
            done += n;
        }
        true
    }
}

/// Whether the units of `f` fill it exactly; `read` takes offsets in the file.
/// `last` is set to where the last unit whose length was seen starts.
fn fits(f: Frame, read: &mut dyn FnMut(u64, &mut [u8]) -> bool, last: &mut u64) -> bool {
    let end = f.at + u64::from(f.len);
    let mut at = f.at;
    while at < end {
        let mut h = [0u8; 6];
        if end - at < 6 || !read(at, &mut h) {
            return false;
        }
        let len = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        if len < 2 || at + 4 + len > end || !f.codec.unit([h[4], h[5]]) {
            return false;
        }
        *last = at;
        at += 4 + len;
    }
    true
}

/// A place where one piece ends and the next starts.
struct Break {
    /// The clusters of the file that can be the first of the next piece.
    choices: Vec<usize>,
    chosen: usize,
    /// What to add to a cluster of the file to get the one on the volume,
    /// before and after the break.
    before: i64,
    after: i64,
    sure: bool,
}

/// What a video can't go on without.
enum Need {
    /// The index, at this offset in the file.
    Index(u64),
    /// The cluster that holds the start of the first frame behind a break.
    Frame(Probe),
}

struct Search {
    need: Need,
    /// Clusters of the volume still to look at.
    left: u64,
}

/// A frame to look for.
struct Probe {
    frame: usize,
    /// Where it starts in its cluster.
    within: usize,
    /// The most its first unit can be long.
    most: u32,
    codec: Codec,
    /// The cluster it was found in.
    found: Option<u32>,
}

impl Probe {
    /// Whether the frame may start in the cluster `here` starts with.
    fn may_be(&self, here: &[u8]) -> bool {
        here.get(self.within..self.within + 6).is_some_and(|h| {
            let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]);
            (2..=self.most).contains(&len) && self.codec.unit([h[4], h[5]])
        })
    }
}

struct Video {
    first: u32,
    size: u64,
    /// The cluster on the volume of each cluster of the file.
    map: Vec<u32>,
    frames: Vec<Frame>,
    /// Frames before this one are in place.
    good: usize,
    breaks: Vec<Break>,
    /// The file and volume cluster of an index found at the end of the file.
    index: Option<(usize, u32)>,
    search: Option<Search>,
    probes: Vec<Probe>,
    /// Part of it wasn't found.
    hole: bool,
}

/// Reads through a file's map.
fn read_mapped(r: &mut Reader, vol: &Volume, map: &[u32], at: u64, out: &mut [u8]) -> bool {
    let mut done = 0;
    while done < out.len() {
        let o = at + done as u64;
        let Some(&c) = map.get((o / vol.cluster) as usize) else {
            return false;
        };
        if !vol.has(c) {
            return false;
        }
        let within = o % vol.cluster;
        let n = (vol.cluster - within).min((out.len() - done) as u64) as usize;
        if !r.read(vol.at(c) + within, &mut out[done..done + n]) {
            return false;
        }
        done += n;
    }
    true
}

impl Volume<'_> {
    fn has(&self, c: u32) -> bool {
        c >= 2 && u64::from(c) < self.count + 2
    }

    fn at(&self, c: u32) -> u64 {
        self.base + u64::from(c - 2) * self.cluster
    }
}

/// One run of clusters.
fn run_from(first: u32, len: usize) -> impl Iterator<Item = u32> {
    (0..len as u32).map(move |i| first.saturating_add(i))
}

impl Video {
    fn fits(&self, r: &mut Reader, vol: &Volume, i: usize) -> bool {
        self.fits_in(r, vol, &self.map, i, &mut 0)
    }

    fn fits_in(&self, r: &mut Reader, vol: &Volume, map: &[u32], i: usize, last: &mut u64) -> bool {
        fits(
            self.frames[i],
            &mut |at, out| read_mapped(r, vol, map, at, out),
            last,
        )
    }

    /// Whether `RUN` frames from `i` fit when the cluster of the file that
    /// holds the start of the first is `c` on the volume.
    fn fits_at(&self, r: &mut Reader, vol: &Volume, i: usize, c: u32) -> bool {
        let start = self.frames[i].at / vol.cluster * vol.cluster;
        let from = vol.at(c);
        self.frames[i..]
            .iter()
            .take(RUN)
            .all(|&f| fits(f, &mut |at, out| r.read(from + (at - start), out), &mut 0))
    }

    /// The first cluster of the file that can't hold what frame `i` was seen
    /// to start with.
    fn after_seen(&self, r: &mut Reader, vol: &Volume, i: usize) -> usize {
        let mut last = self.frames[i].at;
        self.fits_in(r, vol, &self.map, i, &mut last);
        (last / vol.cluster) as usize + 1
    }

    /// A search for frame `i`.
    fn probe(&self, vol: &Volume, i: usize) -> Probe {
        let f = self.frames[i];
        Probe {
            frame: i,
            within: (f.at % vol.cluster) as usize,
            most: f.len - 4,
            codec: f.codec,
            found: None,
        }
    }

    /// Takes the video's frames, and picks some all over it to look for.
    fn set_frames(&mut self, vol: &Volume, frames: Vec<Frame>) {
        self.frames = frames;
        let step = (self.map.len() / PROBES).max(PROBE_GAP);
        let mut picks: Vec<usize> = (step..self.map.len())
            .step_by(step)
            .map(|k| k as u64 * vol.cluster)
            .map(|at| self.frames.partition_point(|f| f.at < at))
            .filter(|&i| i < self.frames.len())
            .collect();
        picks.dedup();
        self.probes = picks.into_iter().map(|i| self.probe(vol, i)).collect();
    }

    /// The first frame from `good` on that isn't in place.
    fn first_bad(&self, r: &mut Reader, vol: &Volume) -> Option<usize> {
        let n = self.frames.len();
        if self.good >= n {
            return None;
        }
        // A few places all over the rest, then the exact one between the last
        // that fits and the first that doesn't.
        let step = ((n - self.good) / CHECKS).max(1);
        let mut below = self.good;
        let mut bad = None;
        for i in (self.good..n).step_by(step).chain([n - 1]) {
            if self.fits(r, vol, i) {
                below = i + 1;
            } else {
                bad = Some(i);
                break;
            }
        }
        let mut bad = bad?;
        while below < bad {
            let mid = below + (bad - below) / 2;
            if self.fits(r, vol, mid) {
                below = mid + 1;
            } else {
                bad = mid;
            }
        }
        Some(bad)
    }

    /// Goes on with the file as far as its pieces are known, then says what to
    /// look for; nothing when all frames are in place.
    fn check(&mut self, r: &mut Reader, vol: &Volume) {
        self.search = None;
        let n = self.frames.len();
        while let Some(bad) = self.first_bad(r, vol) {
            self.good = bad;
            let near = (bad + 1).min(n - 1);
            if near > bad && (near..n).take(RUN).all(|i| self.fits(r, vol, i)) {
                // Damaged where it is, and the file goes on behind it.
                self.hole = true;
                self.good = near;
                continue;
            }
            let Some(c) = self.known_piece(r, vol, near) else {
                self.search = Some(Search {
                    need: Need::Frame(self.probe(vol, near)),
                    left: vol.count,
                });
                return;
            };
            self.join(r, vol, near, c);
            if near == bad {
                break;
            }
        }
        self.good = n;
    }

    /// The cluster that holds the start of frame `i`, when it is in the same
    /// piece as one that was found along the way.
    fn known_piece(&self, r: &mut Reader, vol: &Volume, i: usize) -> Option<u32> {
        let k = self.frames[i].at / vol.cluster;
        self.probes.iter().filter(|p| p.frame >= i).find_map(|p| {
            let back = self.frames[p.frame].at / vol.cluster - k;
            let c = p.found?.checked_sub(u32::try_from(back).ok()?)?;
            (vol.has(c) && self.fits_at(r, vol, i, c)).then_some(c)
        })
    }

    /// Where to start looking: behind the last cluster in place.
    fn look_from(&self, vol: &Volume) -> u32 {
        let k = match self.search.as_ref().map(|s| &s.need) {
            Some(Need::Index(_)) => 0,
            _ => self
                .good
                .checked_sub(1)
                .map_or(0, |i| (self.frames[i].at / vol.cluster) as usize),
        };
        self.map[k].saturating_add(1)
    }

    /// Goes on from the break before frame `good` with cluster `c`, which holds
    /// the start of frame `next`.
    fn join(&mut self, r: &mut Reader, vol: &Volume, next: usize, c: u32) {
        let bad = self.good;
        let to = (self.frames[next].at / vol.cluster) as usize;
        let from = match bad.checked_sub(1) {
            Some(p) => self.after_seen(r, vol, p),
            None => 1,
        }
        .min(to);
        self.split(r, vol, from..to + 1, c, &[bad.saturating_sub(1), bad]);
        self.good = next;
    }

    /// Notes the break that is at one of the file's clusters `at`, of which the
    /// last is `c` on the volume, where the frames `across` have to fit.
    fn split(&mut self, r: &mut Reader, vol: &Volume, at: Range<usize>, c: u32, across: &[usize]) {
        let to = at.end - 1;
        let from = at.start.max(at.end.saturating_sub(MAX_CHOICES));
        let before = i64::from(self.map[from - 1]) - (from as i64 - 1);
        let after = i64::from(c) - to as i64;
        let place = |k: usize, by: i64| u32::try_from(k as i64 + by).unwrap_or(0);
        let mut map = self.map.clone();
        for (k, m) in map.iter_mut().enumerate().skip(from) {
            *m = place(k, after);
        }
        let mut choices = Vec::new();
        for k in from..=to {
            // Cluster `k` starts the new piece, the ones before belong to the old.
            if k > from {
                map[k - 1] = place(k - 1, before);
            }
            if vol.has(place(k, after))
                && across
                    .iter()
                    .all(|&i| self.fits_in(r, vol, &map, i, &mut 0))
            {
                choices.push(k);
            }
        }
        let found = !choices.is_empty();
        if !found {
            choices.push(to);
            self.hole = true;
        }
        let known = choices
            .iter()
            .position(|&k| vol.starts.contains(&place(k, before)));
        self.breaks.push(Break {
            chosen: known.unwrap_or(0),
            sure: found && (choices.len() == 1 || known.is_some()),
            choices,
            before,
            after,
        });
        self.apply(self.breaks.len() - 1, vol);
    }

    /// Maps the file from break `b` on as that break says, up to the next one.
    fn apply(&mut self, b: usize, vol: &Volume) {
        let brk = &self.breaks[b];
        let k = brk.choices[brk.chosen];
        let end = self
            .breaks
            .get(b + 1)
            .map_or(self.map.len(), |n| n.choices[n.chosen]);
        let limit = vol.count as i64 + 2;
        for (range, by) in [(brk.choices[0]..k, brk.before), (k..end, brk.after)] {
            for i in range {
                let c = i as i64 + by;
                self.map[i] = if (2..limit).contains(&c) { c as u32 } else { 0 };
            }
        }
    }

    /// Nothing on the volume goes on with the file right behind the break. Goes
    /// on further back when that part was found.
    fn give_up(&mut self, r: &mut Reader, vol: &Volume) {
        self.hole = true;
        self.search = None;
        let next = self
            .probes
            .iter()
            .filter(|p| p.frame > self.good)
            .find_map(|p| Some((p.frame, p.found?)));
        let Some((i, c)) = next else {
            return;
        };
        // The first frame that this piece still holds.
        let to = self.frames[i].at / vol.cluster;
        let (mut below, mut held) = (self.good, i);
        while below < held {
            let mid = below + (held - below) / 2;
            let back = to - self.frames[mid].at / vol.cluster;
            let ok = u32::try_from(back)
                .ok()
                .and_then(|b| c.checked_sub(b))
                .is_some_and(|c| vol.has(c) && self.fits_at(r, vol, mid, c));
            if ok {
                held = mid;
            } else {
                below = mid + 1;
            }
        }
        let k = (self.frames[held].at / vol.cluster) as usize;
        let after = i64::from(c) - to as i64;
        let before = i64::from(self.map[k.max(1) - 1]) - (k.max(1) as i64 - 1);
        self.breaks.push(Break {
            choices: vec![k.max(1)],
            chosen: 0,
            before,
            after,
            sure: false,
        });
        self.apply(self.breaks.len() - 1, vol);
        self.good = held;
        self.check(r, vol);
    }

    /// The runs of clusters on the volume.
    fn runs(&self) -> Vec<Range<u32>> {
        let mut runs: Vec<Range<u32>> = Vec::new();
        for &c in &self.map {
            match runs.last_mut() {
                Some(r) if r.end == c => r.end += 1,
                _ => runs.push(c..c + 1),
            }
        }
        runs
    }
}

/// Looks for the pieces of `files` (first cluster and size; each taken to be
/// one run so far). Nothing comes back for a file that isn't a video whose index
/// can be used. At most `budget` bytes are read while looking.
pub fn reassemble(
    vol: &Volume,
    files: &[(u32, u64)],
    budget: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, usize),
) -> Vec<Option<Pieces>> {
    let mut r = Reader {
        dev: vol.dev,
        at: 0,
        buf: Vec::new(),
    };
    let mut videos: Vec<Option<Video>> = files
        .iter()
        .map(|&(first, size)| {
            (!cancel.load(Ordering::Relaxed))
                .then(|| open(&mut r, vol, first, size))
                .flatten()
        })
        .collect();
    look(&mut r, vol, &mut videos, budget, cancel, progress);
    for v in videos.iter_mut().flatten() {
        // Cut short: what was found so far has to do.
        if v.search.is_some() {
            v.give_up(&mut r, vol);
            v.search = None;
        }
        close(&mut r, vol, v);
    }
    settle(vol, &mut videos);
    videos
        .into_iter()
        .map(|v| {
            let v = v?;
            let n = v.frames.len();
            // In a file in pieces, clusters behind the last thing that was seen
            // can be anywhere. An index at the end was read as far as it goes.
            let whole = !v.hole
                && n > 0
                && (v.breaks.is_empty()
                    || v.index.is_some()
                    || v.after_seen(&mut r, vol, n - 1) >= v.map.len())
                && v.breaks.iter().all(|b| b.sure)
                && (0..n)
                    .step_by(if v.breaks.is_empty() && v.size > BIG {
                        (n / CHECKS).max(1)
                    } else {
                        1
                    })
                    .all(|i| v.fits(&mut r, vol, i));
            Some(Pieces {
                clusters: v
                    .map
                    .into_iter()
                    .map(|c| if vol.has(c) { c } else { 0 })
                    .collect(),
                whole,
            })
        })
        .collect()
}

/// Reads the start of a file and its index, when that is in the first piece.
fn open(r: &mut Reader, vol: &Volume, first: u32, size: u64) -> Option<Video> {
    if !vol.has(first) || size < 64 || size > vol.count * vol.cluster {
        return None;
    }
    let mut v = Video {
        first,
        size,
        map: run_from(first, size.div_ceil(vol.cluster) as usize).collect(),
        frames: Vec::new(),
        good: 0,
        breaks: Vec::new(),
        index: None,
        search: None,
        probes: Vec::new(),
        hole: false,
    };
    let mut at = 0u64;
    loop {
        let mut h = [0u8; 16];
        if at + 16 > size {
            return None;
        }
        let read = read_mapped(r, vol, &v.map, at, &mut h);
        if at == 0 && &h[4..8] != b"ftyp" {
            return None;
        }
        let len = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            1 => u64::from_be_bytes(h[8..16].try_into().unwrap()),
            n => u64::from(n),
        };
        let named = h[4..8].iter().all(|&b| (0x20..0x7F).contains(&b));
        if !read || !named || len < 8 || len > size - at {
            // No box: the one before goes on past the end of the first piece.
            v.search = Some(Search {
                need: Need::Index(at),
                left: vol.count,
            });
            return Some(v);
        }
        if &h[4..8] == b"moov" {
            if len > MAX_INDEX {
                return None;
            }
            let mut index = vec![0u8; len as usize];
            if !read_mapped(r, vol, &v.map, at, &mut index) {
                return None;
            }
            match frames(&index[8..], size) {
                Some(f) => {
                    v.set_frames(vol, f);
                    v.check(r, vol);
                }
                // A kind of video that can't be checked.
                None if is_index(&index[8..]) => return None,
                // The first piece ends inside the index.
                None => v.hole = true,
            }
            return Some(v);
        }
        at += len;
    }
}

/// Reads the volume in order, round and round, until everything looked for was
/// found or each search has seen all of it.
fn look(
    r: &mut Reader,
    vol: &Volume,
    videos: &mut [Option<Video>],
    budget: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, usize),
) {
    let Some(mut c) = videos
        .iter()
        .flatten()
        .filter(|v| v.search.is_some())
        .map(|v| v.look_from(vol))
        .filter(|&c| vol.has(c))
        .min()
    else {
        return;
    };
    // Videos in one piece keep their clusters: another copy of the same film
    // would fit there just as well.
    let mut taken: Vec<Range<u32>> = videos
        .iter()
        .flatten()
        .filter(|v| v.search.is_none() && !v.hole)
        .flat_map(Video::runs)
        .collect();
    taken.sort_unstable_by_key(|t| t.start);
    let is_taken = |c: u32| {
        let i = taken.partition_point(|t| t.start <= c);
        i > 0 && c < taken[i - 1].end
    };
    let per_chunk = (CHUNK / vol.cluster).max(1);
    let end = vol.count + 2;
    let mut read = 0u64;
    while !cancel.load(Ordering::Relaxed) && read < budget {
        let waiting = videos
            .iter()
            .flatten()
            .filter(|v| v.search.is_some())
            .count();
        if waiting == 0 {
            return;
        }
        progress(
            read as f32 / budget.min(vol.count * vol.cluster).max(1) as f32,
            waiting,
        );
        let n = per_chunk.min(end - u64::from(c)) as u32;
        let len = u64::from(n) * vol.cluster;
        // A little more, for a unit's start across the end.
        let buf = vol
            .dev
            .read_at(vol.at(c), (len + 16) as usize)
            .or_else(|_| vol.dev.read_at(vol.at(c), len as usize))
            .unwrap_or_default();
        read += len;
        for i in 0..n {
            let here = &buf[buf.len().min((u64::from(i) * vol.cluster) as usize)..];
            let mut free = is_taken(c + i).then_some(false);
            for v in videos.iter_mut().flatten() {
                if try_cluster(r, vol, v, c + i, here, &mut free) {
                    // The next search hasn't seen the start of this chunk.
                    if let Some(s) = &mut v.search {
                        s.left += u64::from(i) + 1;
                    }
                }
            }
        }
        for v in videos.iter_mut().flatten() {
            let Some(s) = &mut v.search else { continue };
            s.left = s.left.saturating_sub(u64::from(n));
            if s.left == 0 {
                v.give_up(r, vol);
            }
        }
        c += n;
        if u64::from(c) >= end {
            c = 2;
        }
    }
}

/// Tries cluster `c`, whose bytes `here` starts with, for what `v` needs. Says
/// whether it was that, and `v` has something else to look for now.
fn try_cluster(
    r: &mut Reader,
    vol: &Volume,
    v: &mut Video,
    c: u32,
    here: &[u8],
    free: &mut Option<bool>,
) -> bool {
    let Some(search) = &v.search else {
        return false;
    };
    let mut is_free = || *free.get_or_insert_with(|| !(vol.in_use)(vol.at(c), vol.cluster));
    match search.need {
        Need::Index(at) => {
            let o = (at % vol.cluster) as usize;
            if here.get(o + 4..o + 8) != Some(b"moov") || !is_free() {
                return false;
            }
            let len = u64::from(u32::from_be_bytes(here[o..o + 4].try_into().unwrap()));
            if !(16..=MAX_INDEX.min(v.size - at)).contains(&len) {
                return false;
            }
            let mut index = vec![0u8; len as usize];
            if !r.read(vol.at(c) + o as u64, &mut index) {
                return false;
            }
            let Some(frames) = frames(&index[8..], at) else {
                return false;
            };
            // Another video's index can be at the same place in its cluster.
            v.frames = frames;
            if !v.fits(r, vol, 0) {
                v.frames.clear();
                return false;
            }
            let frames = std::mem::take(&mut v.frames);
            v.set_frames(vol, frames);
            let k = (at / vol.cluster) as usize;
            v.index = Some((k, c));
            v.good = 1;
            v.check(r, vol);
            true
        }
        Need::Frame(ref near) => {
            for t in 0..v.probes.len() {
                let p = &v.probes[t];
                if p.found.is_none() && p.may_be(here) && v.fits_at(r, vol, p.frame, c) && is_free()
                {
                    v.probes[t].found = Some(c);
                }
            }
            if !near.may_be(here) || !v.fits_at(r, vol, near.frame, c) || !is_free() {
                return false;
            }
            let i = near.frame;
            v.join(r, vol, i, c);
            v.check(r, vol);
            true
        }
    }
}

/// Puts an index that was found apart from the rest in its place.
fn close(r: &mut Reader, vol: &Volume, v: &mut Video) {
    let Some((k, c)) = v.index else { return };
    if v.map[k] == c {
        return;
    }
    let last = v.frames.len() - 1;
    let from = v.after_seen(r, vol, last);
    if v.hole || from > k {
        let after = i64::from(c) - k as i64;
        let before = i64::from(v.map[k - 1]) - (k as i64 - 1);
        v.breaks.push(Break {
            choices: vec![k],
            chosen: 0,
            before,
            after,
            sure: true,
        });
        v.apply(v.breaks.len() - 1, vol);
    } else {
        v.split(r, vol, from..k + 1, c, &[last]);
    }
}

/// Where a break can be at more than one cluster, takes the one that goes with
/// the other files: no cluster in two of them, and pieces that lie against each
/// other.
fn settle(vol: &Volume, videos: &mut [Option<Video>]) {
    for _ in 0..4 {
        let mut changed = false;
        for at in 0..videos.len() {
            if !videos[at]
                .as_ref()
                .is_some_and(|v| v.breaks.iter().any(|b| !b.sure))
            {
                continue;
            }
            let me = videos[at].as_ref().map(|v| (v.first, v.size));
            let others: Vec<Range<u32>> = videos
                .iter()
                .flatten()
                .filter(|v| Some((v.first, v.size)) != me && !v.hole)
                .flat_map(Video::runs)
                .collect();
            let v = videos[at].as_mut().unwrap();
            for b in 0..v.breaks.len() {
                let brk = &v.breaks[b];
                if brk.sure || brk.choices.len() < 2 {
                    continue;
                }
                let place = |k: usize, by: i64| u32::try_from(k as i64 + by).unwrap_or(0);
                let (lo, hi) = (brk.choices[0], *brk.choices.last().unwrap());
                let (old, new) = (
                    place(lo, brk.before)..place(hi, brk.before),
                    place(lo, brk.after)..place(hi, brk.after),
                );
                let near: Vec<&Range<u32>> = others
                    .iter()
                    .filter(|o| {
                        [&old, &new]
                            .iter()
                            .any(|r| o.start <= r.end + 1 && r.start <= o.end + 1)
                    })
                    .collect();
                let score = |k: usize| {
                    let shared = (lo..k)
                        .map(|i| place(i, brk.before))
                        .chain((k..hi).map(|i| place(i, brk.after)))
                        .filter(|c| near.iter().any(|o| o.contains(c)))
                        .count() as i64;
                    let next = place(k, brk.before);
                    let against = i64::from(
                        near.iter().any(|o| o.start == next) || vol.starts.contains(&next),
                    ) + i64::from(near.iter().any(|o| o.end == place(k, brk.after)));
                    against - 4 * shared
                };
                let best = (0..brk.choices.len())
                    .rev()
                    .max_by_key(|&i| score(brk.choices[i]))
                    .unwrap();
                // Between two other files on both sides: no other place is left.
                let top = score(brk.choices[best]);
                let only = brk.choices.iter().filter(|&&k| score(k) == top).count() == 1;
                let sure = top == 2 && only;
                if best != brk.chosen {
                    v.breaks[b].chosen = best;
                    v.apply(b, vol);
                    changed = true;
                }
                v.breaks[b].sure = sure;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Checks the frames of a finished video of `size` bytes against `index`, the
/// body of its `moov` box: where the first one that doesn't fit starts, if any
/// does. `None` for a kind of video that can't be checked.
pub fn first_misfit(
    index: &[u8],
    size: u64,
    read: &mut dyn FnMut(u64, &mut [u8]) -> bool,
) -> Option<Option<u64>> {
    let frames = frames(index, size)?;
    let bad = frames.into_iter().find(|&f| !fits(f, read, &mut 0));
    Some(bad.map(|f| f.at))
}

// ================================= The index =================================

/// The boxes in `b`: type and body.
fn boxes(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        let h = b.get(at..at + 8)?;
        let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
        let body = b.get(at + 8..at.checked_add(len)?)?;
        at += len;
        Some((&h[4..8], body))
    })
}

fn child<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, name| {
        boxes(b).find(|(t, _)| t == *name).map(|(_, body)| body)
    })
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().unwrap()))
}

/// Whether the boxes in the body of a `moov` box fill it, down to the tables.
fn is_index(moov: &[u8]) -> bool {
    let full = |b: &[u8]| boxes(b).map(|(_, body)| body.len() + 8).sum::<usize>() == b.len();
    full(moov)
        && child(moov, &[b"mvhd"]).is_some()
        && boxes(moov)
            .filter(|(t, _)| t == b"trak")
            .all(|(_, t)| full(t) && child(t, &[b"mdia", b"minf", b"stbl"]).is_some_and(full))
}

/// The codec of a sample description whose units start with four-byte lengths.
fn codec(stsd: &[u8]) -> Option<Codec> {
    let (kind, body) = boxes(stsd.get(8..)?).next()?;
    // The fixed part of a video sample entry, then its boxes.
    let inner = body.get(78..)?;
    let (codec, size) = match kind {
        b"avc1" | b"avc3" => (Codec::Avc, *child(inner, &[b"avcC"])?.get(4)?),
        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => (Codec::Hevc, *child(inner, &[b"hvcC"])?.get(21)?),
        _ => return None,
    };
    (size & 3 == 3).then_some(codec)
}

/// The frames of the video tracks in the body of a `moov` box, in the order
/// they are in the file. All have to end by `limit`.
fn frames(moov: &[u8], limit: u64) -> Option<Vec<Frame>> {
    let mut out = Vec::new();
    for (_, trak) in boxes(moov).filter(|(t, _)| t == b"trak") {
        let Some(stbl) = child(trak, &[b"mdia", b"minf", b"stbl"]) else {
            continue;
        };
        let Some(codec) = child(stbl, &[b"stsd"]).and_then(codec) else {
            continue;
        };
        let sizes = child(stbl, &[b"stsz"])?;
        let same = be32(sizes, 4)?;
        let count = be32(sizes, 8)? as usize;
        if same != 0 || sizes.len() < 12 + count * 4 {
            return None;
        }
        let per_chunk = child(stbl, &[b"stsc"])?;
        let groups = be32(per_chunk, 4)? as usize;
        let (offsets, wide) = match child(stbl, &[b"stco"]) {
            Some(b) => (b, false),
            None => (child(stbl, &[b"co64"])?, true),
        };
        let chunks = be32(offsets, 4)? as usize;
        let mut group = 0usize;
        let mut i = 0usize;
        for chunk in 0..chunks {
            let mut at = if wide {
                u64::from(be32(offsets, 8 + chunk * 8)?) << 32
                    | u64::from(be32(offsets, 12 + chunk * 8)?)
            } else {
                u64::from(be32(offsets, 8 + chunk * 4)?)
            };
            while group + 1 < groups && be32(per_chunk, 8 + (group + 1) * 12)? as usize <= chunk + 1
            {
                group += 1;
            }
            for _ in 0..be32(per_chunk, 12 + group * 12)? {
                if i >= count {
                    break;
                }
                let len = be32(sizes, 12 + i * 4)?;
                if at.checked_add(u64::from(len))? > limit {
                    return None;
                }
                // Some have empty frames, which say nothing.
                if len >= 6 {
                    out.push(Frame { at, len, codec });
                }
                at += u64::from(len);
                i += 1;
            }
        }
    }
    out.sort_unstable_by_key(|f| f.at);
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
pub(crate) mod tests;
