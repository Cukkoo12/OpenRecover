//! Copies a disk, partition or image into a `.img` file, built for failing drives.
//!
//! The way to work on a dying disk is to read it once into an image and scan the
//! image. A failing drive gets worse with every read and can hang on a bad spot,
//! so the copy goes healthy-first, like `ddrescue`:
//!
//! 1. **Pass 1 (copy)** reads big chunks front to back. When a read fails (or is
//!    very slow) the chunk is *not* retried: the copy jumps ahead (64 KB, doubling
//!    up to 16 MB while errors continue) and leaves the skipped area for later.
//! 2. **Pass 2 (skipped areas)** goes back over what pass 1 left: first in 64 KB
//!    blocks, then sector by sector inside the blocks that still fail.
//! 3. **Pass 3 (retry)** reads the remaining bad sectors again, `retries` times.
//!
//! The image file is the full size from the start, so unread areas are zeros and
//! every byte stays at its real offset. Next to it, `<image>.map` records what is
//! known about every range (a text file in the layout GNU ddrescue uses). It is
//! rewritten atomically every few seconds; if the program or the drive dies, the
//! next run continues from the map instead of starting over.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::core::device::BlockDevice;

/// Pass 1 reads this much at a time.
const COPY_BLOCK: u64 = 1024 * 1024;
/// First jump after a failed or slow read in pass 1; doubles up to `MAX_SKIP`.
const MIN_SKIP: u64 = 64 * 1024;
const MAX_SKIP: u64 = 16 * 1024 * 1024;
/// Pass 2 first re-reads skipped areas in blocks of this size.
const TRIM_BLOCK: u64 = 64 * 1024;
/// Slow reads kept for the map file / summary.
const MAX_SLOW_AREAS: usize = 200;

/// What is known about a range of the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// `?` not read yet.
    NonTried,
    /// `*` skipped or failed in pass 1; pass 2 reads it in smaller blocks.
    NonTrimmed,
    /// `/` failed in a 64 KB block; pass 2 reads it sector by sector.
    NonScraped,
    /// `-` a sector that failed every attempt so far.
    Bad,
    /// `+` read and written to the image.
    Finished,
}

impl Status {
    pub fn to_char(self) -> char {
        match self {
            Status::NonTried => '?',
            Status::NonTrimmed => '*',
            Status::NonScraped => '/',
            Status::Bad => '-',
            Status::Finished => '+',
        }
    }

    pub fn from_char(c: char) -> Option<Status> {
        Some(match c {
            '?' => Status::NonTried,
            '*' => Status::NonTrimmed,
            '/' => Status::NonScraped,
            '-' => Status::Bad,
            '+' => Status::Finished,
            _ => return None,
        })
    }
}

/// Status of every byte of the source: sorted, non-overlapping, adjacent ranges
/// with the same status are merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescueMap {
    total: u64,
    /// start -> (end, status)
    ranges: BTreeMap<u64, (u64, Status)>,
}

impl RescueMap {
    pub fn new(total: u64) -> Self {
        let mut ranges = BTreeMap::new();
        if total > 0 {
            ranges.insert(0, (total, Status::NonTried));
        }
        Self { total, ranges }
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// All ranges in order as `(start, end, status)`.
    pub fn ranges(&self) -> impl Iterator<Item = (u64, u64, Status)> + '_ {
        self.ranges.iter().map(|(&s, &(e, st))| (s, e, st))
    }

    pub fn set(&mut self, start: u64, end: u64, status: Status) {
        let end = end.min(self.total);
        if start >= end {
            return;
        }
        // An entry that starts before `start` and reaches into the new range.
        if let Some((&s, &(e, st))) = self.ranges.range(..start).next_back() {
            if e > start {
                self.ranges.insert(s, (start, st));
                if e > end {
                    self.ranges.insert(end, (e, st));
                }
            }
        }
        let inside: Vec<u64> = self.ranges.range(start..end).map(|(&k, _)| k).collect();
        for k in inside {
            if let Some((e, st)) = self.ranges.remove(&k) {
                if e > end {
                    self.ranges.insert(end, (e, st));
                }
            }
        }
        self.ranges.insert(start, (end, status));
        self.merge_at(start);
    }

    fn merge_at(&mut self, start: u64) {
        let Some(&(mut end, status)) = self.ranges.get(&start) else {
            return;
        };
        let mut key = start;
        if let Some((&ps, &(pe, pst))) = self.ranges.range(..start).next_back() {
            if pe == start && pst == status {
                self.ranges.remove(&start);
                self.ranges.insert(ps, (end, status));
                key = ps;
            }
        }
        if let Some(&(ne, nst)) = self.ranges.get(&end) {
            if nst == status {
                self.ranges.remove(&end);
                end = ne;
                self.ranges.insert(key, (end, status));
            }
        }
    }

    /// Changes only the parts of `start..end` that currently have status `from`.
    pub fn set_where(&mut self, start: u64, end: u64, from: Status, to: Status) {
        let from_key = self
            .ranges
            .range(..=start)
            .next_back()
            .map_or(start, |(&k, _)| k);
        let hits: Vec<(u64, u64)> = self
            .ranges
            .range(from_key..)
            .take_while(|(&s, _)| s < end)
            .filter(|(_, &(e, st))| st == from && e > start)
            .map(|(&s, &(e, _))| (s.max(start), e.min(end)))
            .collect();
        for (s, e) in hits {
            self.set(s, e, to);
        }
    }

    /// The first stretch with `status` at or after `from`, clipped to start at `from`.
    pub fn first(&self, status: Status, from: u64) -> Option<(u64, u64)> {
        if let Some((_, &(e, st))) = self.ranges.range(..=from).next_back() {
            if e > from && st == status {
                return Some((from, e));
            }
        }
        self.ranges
            .range((Bound::Excluded(from), Bound::Unbounded))
            .find(|(_, &(_, st))| st == status)
            .map(|(&s, &(e, _))| (s, e))
    }

    pub fn ranges_with(&self, status: Status) -> Vec<(u64, u64)> {
        self.ranges()
            .filter(|&(_, _, st)| st == status)
            .map(|(s, e, _)| (s, e))
            .collect()
    }

    pub fn bytes(&self, status: Status) -> u64 {
        self.ranges()
            .filter(|&(_, _, st)| st == status)
            .map(|(s, e, _)| e - s)
            .sum()
    }

    /// Renders the map file. `current` is (position, status char, pass) of the work in progress.
    fn to_text(&self, current: (u64, char, u8), slow: &[(u64, u64, f64)], sector: u64) -> String {
        let good = self.bytes(Status::Finished);
        let bad = self.bytes(Status::Bad);
        let mut t = String::new();
        let _ = writeln!(
            t,
            "# OpenRecover rescue map (same layout as GNU ddrescue's mapfile)"
        );
        let _ = writeln!(
            t,
            "# Source size: {} bytes (0x{:X}), sector size {}",
            self.total, self.total, sector
        );
        let _ = writeln!(
            t,
            "# Status: ? non-tried   * non-trimmed (skipped, read in pass 2)   / non-scraped (read sector by sector)"
        );
        let _ = writeln!(
            t,
            "#         - bad sector (unreadable so far)   + finished (in the image)"
        );
        let _ = writeln!(
            t,
            "# Finished: {} bytes   Bad: {} bytes   Not read yet: {} bytes",
            good,
            bad,
            self.total - good - bad
        );
        for (start, len, secs) in slow {
            let _ = writeln!(
                t,
                "# slow read: 0x{:X} size 0x{:X} took {:.1}s",
                start, len, secs
            );
        }
        let _ = writeln!(t, "# current_pos  current_status  current_pass");
        let _ = writeln!(t, "0x{:X}     {}     {}", current.0, current.1, current.2);
        let _ = writeln!(t, "#      pos        size  status");
        for (s, e, st) in self.ranges() {
            let _ = writeln!(t, "0x{:X}  0x{:X}  {}", s, e - s, st.to_char());
        }
        t
    }

    /// Parses a map file written by [`RescueMap::to_text`] (or by GNU ddrescue).
    pub fn parse(text: &str) -> Result<RescueMap, String> {
        fn num(s: &str) -> Result<u64, String> {
            let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                Some(h) => u64::from_str_radix(h, 16),
                None => s.parse(),
            };
            r.map_err(|_| format!("bad number '{}'", s))
        }
        let mut blocks: Vec<(u64, u64, Status)> = Vec::new();
        let mut seen_current = false;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let tok: Vec<&str> = line.split_whitespace().collect();
            if !seen_current {
                seen_current = true;
                if tok.len() < 2 {
                    return Err(format!("bad status line '{}'", line));
                }
                continue;
            }
            if tok.len() < 3 {
                return Err(format!("bad line '{}'", line));
            }
            let pos = num(tok[0])?;
            let size = num(tok[1])?;
            let mut chars = tok[2].chars();
            let status = chars
                .next()
                .filter(|_| chars.next().is_none())
                .and_then(Status::from_char)
                .ok_or_else(|| format!("unknown status '{}'", tok[2]))?;
            blocks.push((pos, size, status));
        }
        let mut expect = 0u64;
        for &(pos, size, _) in &blocks {
            if pos != expect {
                return Err(format!(
                    "ranges are not contiguous at 0x{:X} (expected 0x{:X})",
                    pos, expect
                ));
            }
            expect = pos
                .checked_add(size)
                .ok_or_else(|| "range too large".to_string())?;
        }
        let mut map = RescueMap::new(expect);
        for (pos, size, status) in blocks {
            map.set(pos, pos + size, status);
        }
        Ok(map)
    }
}

/// Settings for [`create_image`].
#[derive(Debug, Clone)]
pub struct ImageOptions {
    /// How many times pass 3 re-reads the sectors that still fail.
    pub retries: u32,
    /// Require an existing image + map to continue (error if there is nothing to
    /// resume). An existing image with a map is always continued.
    pub resume: bool,
    /// Start over: overwrite an existing image and map.
    pub force: bool,
    /// A read that takes at least this long counts as slow: it is reported and the
    /// copy jumps ahead of that spot.
    pub slow_threshold: Duration,
    /// How often the map file is rewritten.
    pub map_interval: Duration,
    /// Minimum time between progress callbacks.
    pub progress_interval: Duration,
    /// In pass 1, after this many failed chunks in a row, check that the source
    /// still answers (a read of an area that worked before) and stop if it does not.
    pub probe_every: u32,
}

impl Default for ImageOptions {
    fn default() -> Self {
        Self {
            retries: 2,
            resume: false,
            force: false,
            slow_threshold: Duration::from_secs(4),
            map_interval: Duration::from_secs(5),
            progress_interval: Duration::from_millis(250),
            probe_every: 64,
        }
    }
}

/// A snapshot handed to the progress callback.
#[derive(Debug, Clone, Default)]
pub struct ImageProgress {
    /// 1 = copy, 2 = skipped areas, 3 = retry bad sectors.
    pub pass: u8,
    /// In pass 3: the current round (1-based) and the number of rounds.
    pub retry_round: u32,
    pub retries: u32,
    pub total_bytes: u64,
    /// Bytes safely in the image.
    pub good_bytes: u64,
    /// Bytes that failed every attempt so far.
    pub bad_bytes: u64,
    /// Bytes not read yet or waiting for a later pass.
    pub remaining_bytes: u64,
    /// Where the current read is.
    pub position: u64,
    /// Recent read speed in bytes per second (0 until measured).
    pub speed_bps: f64,
    /// Reads so far that took longer than the slow threshold.
    pub slow_events: u32,
    /// This run continues an earlier one.
    pub resumed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ImageSummary {
    pub total_bytes: u64,
    /// Bytes read and written to the image.
    pub good_bytes: u64,
    /// Bytes that could not be read (zeros in the image).
    pub bad_bytes: u64,
    /// Bytes never attempted or still pending (only after a cancel).
    pub remaining_bytes: u64,
    pub unreadable_sectors: u64,
    pub cancelled: bool,
    pub resumed: bool,
    pub elapsed_secs: f64,
    pub map_path: PathBuf,
    pub slow_events: u32,
    /// (start, length, seconds) of the slowest reads seen in this run.
    pub slow_areas: Vec<(u64, u64, f64)>,
}

impl ImageSummary {
    /// Every byte was either copied or confirmed unreadable.
    pub fn complete(&self) -> bool {
        !self.cancelled && self.remaining_bytes == 0
    }
}

/// `<image>.map`
pub fn map_path(image: &Path) -> PathBuf {
    let mut name = image.file_name().unwrap_or_default().to_os_string();
    name.push(".map");
    image.with_file_name(name)
}

fn is_fatal(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
    )
}

/// Copies all of `dev` into `out`, keeping a map next to it (see the module docs).
///
/// `dev` should report read errors instead of hiding them (use
/// `open_device_for_imaging`, not the zero-filling scan reader). An existing
/// image is continued when its map exists; without a map it is never touched
/// unless `opts.force` is set. `progress` runs at most every
/// `opts.progress_interval`.
pub fn create_image(
    dev: &dyn BlockDevice,
    out: &Path,
    opts: &ImageOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&ImageProgress),
) -> io::Result<ImageSummary> {
    crate::core::background_priority();
    let total = dev.total_size();
    if total == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the source is empty or its size could not be read",
        ));
    }
    let map_file = map_path(out);
    let (img_exists, map_exists) = (out.exists(), map_file.exists());
    let resume = if opts.force {
        false
    } else if img_exists && map_exists {
        true
    } else if img_exists {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{} already exists but {} does not; refusing to overwrite it (use --force to start over)",
                out.display(),
                map_file.display()
            ),
        ));
    } else if opts.resume {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("nothing to resume: {} not found", out.display()),
        ));
    } else {
        false
    };

    let (map, file) = if resume {
        let text = std::fs::read_to_string(&map_file)?;
        let map = RescueMap::parse(&text).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a valid map: {}", map_file.display(), e),
            )
        })?;
        if map.total() != total {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} describes {} bytes but the source has {}; it belongs to another disk",
                    map_file.display(),
                    map.total(),
                    total
                ),
            ));
        }
        let file = OpenOptions::new().read(true).write(true).open(out)?;
        if file.metadata()?.len() != total {
            file.set_len(total)?;
        }
        (map, file)
    } else {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(out)?;
        // Full size from the start: whatever is never read stays zero at its offset.
        file.set_len(total)?;
        (RescueMap::new(total), file)
    };

    let now = Instant::now();
    let mut job = Job {
        dev,
        file,
        map,
        map_path: map_file.clone(),
        opts,
        cancel,
        progress,
        unit: dev.sector_size().max(512) as u64,
        pass: 1,
        retry_round: 0,
        stage: '?',
        pos: 0,
        started: now,
        last_map: now,
        last_report: now,
        speed: 0.0,
        speed_at: now,
        speed_good: 0,
        slow_areas: Vec::new(),
        slow_events: 0,
        last_slow: false,
        resumed: resume,
        cancelled: false,
    };
    job.speed_good = job.map.bytes(Status::Finished);
    job.report();
    let result = job.run();
    // Whatever happened, keep the progress.
    let saved = job.save_map();
    result?;
    saved?;
    job.file.sync_all()?;
    job.report();

    let good = job.map.bytes(Status::Finished);
    let bad = job.map.bytes(Status::Bad);
    Ok(ImageSummary {
        total_bytes: total,
        good_bytes: good,
        bad_bytes: bad,
        remaining_bytes: total - good - bad,
        unreadable_sectors: bad.div_ceil(job.unit),
        cancelled: job.cancelled,
        resumed: resume,
        elapsed_secs: job.started.elapsed().as_secs_f64(),
        map_path: map_file,
        slow_events: job.slow_events,
        slow_areas: job.slow_areas,
    })
}

enum Got {
    Data(Vec<u8>),
    Failed,
}

struct Job<'a> {
    dev: &'a dyn BlockDevice,
    file: File,
    map: RescueMap,
    map_path: PathBuf,
    opts: &'a ImageOptions,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(&ImageProgress),
    unit: u64,
    pass: u8,
    retry_round: u32,
    /// Status char of the current stage, for the map's `current_status`.
    stage: char,
    pos: u64,
    started: Instant,
    last_map: Instant,
    last_report: Instant,
    speed: f64,
    speed_at: Instant,
    speed_good: u64,
    slow_areas: Vec<(u64, u64, f64)>,
    slow_events: u32,
    last_slow: bool,
    resumed: bool,
    cancelled: bool,
}

impl Job<'_> {
    fn run(&mut self) -> io::Result<()> {
        self.pass1()?;
        if self.cancelled {
            return Ok(());
        }
        self.pass2()?;
        if self.cancelled {
            return Ok(());
        }
        self.pass3()
    }

    fn check_cancel(&mut self) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            self.cancelled = true;
        }
        self.cancelled
    }

    /// Pass 1: big chunks; after an error or a slow read, jump ahead without retrying.
    fn pass1(&mut self) -> io::Result<()> {
        self.pass = 1;
        self.stage = '?';
        let total = self.map.total();
        let mut skip = MIN_SKIP;
        let mut failures = 0u32;
        let mut pos = 0u64;
        while let Some((s, e)) = self.map.first(Status::NonTried, pos) {
            if self.check_cancel() {
                return Ok(());
            }
            let end = e.min((s / COPY_BLOCK + 1) * COPY_BLOCK);
            let len = end - s;
            self.pos = s;
            let got = self.read(s, len)?;
            let slow = self.last_slow;
            let ok = self.settle(s, len, got, Status::NonTrimmed)?;
            pos = end;
            if ok && !slow {
                skip = MIN_SKIP;
                failures = 0;
            } else {
                if !ok {
                    failures += 1;
                    if self.opts.probe_every > 0 && failures.is_multiple_of(self.opts.probe_every) {
                        self.probe_alive()?;
                    }
                }
                let skip_end = (end + skip).min(total);
                self.map
                    .set_where(end, skip_end, Status::NonTried, Status::NonTrimmed);
                pos = skip_end;
                skip = (skip * 2).min(MAX_SKIP);
            }
            self.tick()?;
        }
        Ok(())
    }

    /// Pass 2: skipped areas in 64 KB blocks, then failing blocks sector by sector.
    fn pass2(&mut self) -> io::Result<()> {
        self.pass = 2;
        self.stage = '*';
        for (s, e) in self.map.ranges_with(Status::NonTrimmed) {
            self.read_blocks(s, e, TRIM_BLOCK, Status::NonScraped)?;
            if self.cancelled {
                return Ok(());
            }
        }
        self.stage = '/';
        for (s, e) in self.map.ranges_with(Status::NonScraped) {
            self.read_blocks(s, e, self.unit, Status::Bad)?;
            if self.cancelled {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Pass 3: read the bad sectors again, `retries` times.
    fn pass3(&mut self) -> io::Result<()> {
        self.pass = 3;
        self.stage = '-';
        for round in 1..=self.opts.retries {
            let bad = self.map.ranges_with(Status::Bad);
            if bad.is_empty() {
                break;
            }
            self.retry_round = round;
            for (s, e) in bad {
                self.read_blocks(s, e, self.unit, Status::Bad)?;
                if self.cancelled {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Reads `s..e` in blocks aligned to `blk`; a block that fails gets `fail`.
    fn read_blocks(&mut self, s: u64, e: u64, blk: u64, fail: Status) -> io::Result<()> {
        let mut p = s;
        while p < e {
            if self.check_cancel() {
                return Ok(());
            }
            let end = e.min((p / blk + 1) * blk);
            self.pos = p;
            let got = self.read(p, end - p)?;
            self.settle(p, end - p, got, fail)?;
            p = end;
            self.tick()?;
        }
        Ok(())
    }

    /// One read from the source; records slow reads. Only errors that mean "you
    /// may not read this at all" come back as `Err`.
    fn read(&mut self, start: u64, len: u64) -> io::Result<Got> {
        let t = Instant::now();
        let res = self.dev.read_at(start, len as usize);
        let took = t.elapsed();
        self.last_slow = took >= self.opts.slow_threshold;
        if self.last_slow {
            self.slow_events += 1;
            if self.slow_areas.len() >= MAX_SLOW_AREAS {
                self.slow_areas.remove(0);
            }
            self.slow_areas.push((start, len, took.as_secs_f64()));
        }
        match res {
            Ok(b) if !b.is_empty() => Ok(Got::Data(b)),
            Ok(_) => Ok(Got::Failed),
            Err(e) if is_fatal(&e) => Err(e),
            Err(_) => Ok(Got::Failed),
        }
    }

    /// Writes what was read and updates the map. Returns whether all `len` bytes were read.
    fn settle(&mut self, start: u64, len: u64, got: Got, fail: Status) -> io::Result<bool> {
        match got {
            Got::Data(mut buf) => {
                buf.truncate(len as usize);
                self.file.seek(SeekFrom::Start(start))?;
                self.file.write_all(&buf)?;
                let n = buf.len() as u64;
                self.map.set(start, start + n, Status::Finished);
                if n < len {
                    self.map.set(start + n, start + len, fail);
                }
                Ok(n == len)
            }
            Got::Failed => {
                self.map.set(start, start + len, fail);
                Ok(false)
            }
        }
    }

    /// After many failed chunks: does the source still answer where it worked before?
    fn probe_alive(&self) -> io::Result<()> {
        let Some((s, _)) = self.map.first(Status::Finished, 0) else {
            return Ok(());
        };
        match self.dev.read_at(s, self.unit as usize) {
            Ok(b) if !b.is_empty() => Ok(()),
            _ => Err(io::Error::other(
                "the source stopped responding (an area that read fine earlier now fails). \
                 Progress is saved in the map; reconnect the drive and run the same command again to continue",
            )),
        }
    }

    fn tick(&mut self) -> io::Result<()> {
        if self.last_map.elapsed() >= self.opts.map_interval {
            self.save_map()?;
        }
        if self.last_report.elapsed() >= self.opts.progress_interval {
            self.report();
        }
        Ok(())
    }

    /// Flushes the image, then rewrites the map atomically (temp file + rename),
    /// so the map never claims more than the image holds.
    fn save_map(&mut self) -> io::Result<()> {
        self.last_map = Instant::now();
        self.file.sync_data()?;
        let text = self.map.to_text(
            (self.pos, self.stage, self.pass),
            &self.slow_areas,
            self.unit,
        );
        let mut tmp_name = self.map_path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".tmp");
        let tmp = self.map_path.with_file_name(tmp_name);
        {
            let mut f = File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.map_path)
    }

    fn report(&mut self) {
        let now = Instant::now();
        self.last_report = now;
        let good = self.map.bytes(Status::Finished);
        let bad = self.map.bytes(Status::Bad);
        let dt = now.duration_since(self.speed_at).as_secs_f64();
        if dt >= 1.0 {
            self.speed = good.saturating_sub(self.speed_good) as f64 / dt;
            self.speed_at = now;
            self.speed_good = good;
        }
        let total = self.map.total();
        (self.progress)(&ImageProgress {
            pass: self.pass,
            retry_round: self.retry_round,
            retries: self.opts.retries,
            total_bytes: total,
            good_bytes: good,
            bad_bytes: bad,
            remaining_bytes: total - good - bad,
            position: self.pos,
            speed_bps: self.speed,
            slow_events: self.slow_events,
            resumed: self.resumed,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;

    const SECTOR: u64 = 512;
    const MB: u64 = 1024 * 1024;

    /// A disk in memory that fails on demand.
    struct FakeDisk {
        data: Vec<u8>,
        /// Always fail.
        bad: Vec<Range<u64>>,
        /// Fail the first N reads that touch the range, then work.
        flaky: Vec<(Range<u64>, Mutex<u32>)>,
        /// Reads touching the range take this long.
        slow: Vec<(Range<u64>, Duration)>,
        /// After this many reads everything fails (unplugged).
        die_after: Option<u64>,
        reads: AtomicU64,
        log: Mutex<Vec<(u64, usize)>>,
    }

    impl FakeDisk {
        fn new(size: u64) -> Self {
            let data = (0..size)
                .map(|i| ((i * 7 + i / 512) % 251) as u8 + 1) // never zero
                .collect();
            Self {
                data,
                bad: Vec::new(),
                flaky: Vec::new(),
                slow: Vec::new(),
                die_after: None,
                reads: AtomicU64::new(0),
                log: Mutex::new(Vec::new()),
            }
        }
        fn flaky(mut self, r: Range<u64>, fails: u32) -> Self {
            self.flaky.push((r, Mutex::new(fails)));
            self
        }
    }

    fn overlaps(a: &Range<u64>, off: u64, end: u64) -> bool {
        off < a.end && end > a.start
    }

    impl BlockDevice for FakeDisk {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let n = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
            self.log.lock().unwrap().push((offset, len));
            let end = (offset + len as u64).min(self.data.len() as u64);
            if self.die_after.is_some_and(|d| n > d) {
                return Err(io::Error::other("device gone"));
            }
            for (r, d) in &self.slow {
                if overlaps(r, offset, end) {
                    std::thread::sleep(*d);
                }
            }
            if self.bad.iter().any(|r| overlaps(r, offset, end)) {
                return Err(io::Error::other("CRC error"));
            }
            for (r, left) in &self.flaky {
                if overlaps(r, offset, end) {
                    let mut left = left.lock().unwrap();
                    if *left > 0 {
                        *left -= 1;
                        return Err(io::Error::other("transient error"));
                    }
                }
            }
            Ok(self.data[offset as usize..end as usize].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.data.len() as u64
        }
        fn sector_size(&self) -> u32 {
            SECTOR as u32
        }
    }

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "openrecover_img_{}_{}.img",
            tag,
            std::process::id()
        ))
    }

    fn cleanup(out: &Path) {
        let _ = std::fs::remove_file(out);
        let _ = std::fs::remove_file(map_path(out));
    }

    fn fast_opts() -> ImageOptions {
        ImageOptions {
            map_interval: Duration::ZERO,
            progress_interval: Duration::ZERO,
            ..Default::default()
        }
    }

    fn run(dev: &FakeDisk, out: &Path, opts: &ImageOptions) -> io::Result<ImageSummary> {
        create_image(dev, out, opts, &AtomicBool::new(false), &mut |_| {})
    }

    /// Zeroes whole sectors that overlap `r` in a copy of the data.
    fn zero_sectors(data: &mut [u8], r: &Range<u64>) {
        let s = r.start / SECTOR * SECTOR;
        let e = r.end.div_ceil(SECTOR) * SECTOR;
        data[s as usize..e as usize].fill(0);
    }

    #[test]
    fn good_ranges_are_copied_and_bad_ones_are_zero() {
        let mut dev = FakeDisk::new(8 * MB);
        dev.bad = vec![
            100..101,                 // one sector near the start
            3_000_000..3_001_500,     // a few sectors
            5 * MB..5 * MB + 300_000, // a larger dead area (skip ahead grows)
            8 * MB - 600..8 * MB,     // the very end
        ];
        let out = temp_path("bad");
        cleanup(&out);

        let mut seen_passes = Vec::new();
        let sum = create_image(
            &dev,
            &out,
            &fast_opts(),
            &AtomicBool::new(false),
            &mut |p| {
                if seen_passes.last() != Some(&p.pass) {
                    seen_passes.push(p.pass);
                }
            },
        )
        .unwrap();

        let mut expected = dev.data.clone();
        for r in &dev.bad {
            zero_sectors(&mut expected, r);
        }
        let image = std::fs::read(&out).unwrap();
        assert!(image == expected, "image differs from expected");

        let bad_bytes = expected.iter().filter(|&&b| b == 0).count() as u64;
        assert_eq!(sum.bad_bytes, bad_bytes);
        assert_eq!(sum.good_bytes, 8 * MB - bad_bytes);
        assert_eq!(sum.remaining_bytes, 0);
        assert!(sum.complete());
        assert_eq!(sum.unreadable_sectors, bad_bytes / SECTOR);
        assert_eq!(seen_passes, vec![1, 2, 3]);
        // The map next to the image says the same.
        let map = RescueMap::parse(&std::fs::read_to_string(&sum.map_path).unwrap()).unwrap();
        assert_eq!(map.bytes(Status::Bad), bad_bytes);
        assert_eq!(map.bytes(Status::Finished), sum.good_bytes);
        cleanup(&out);
    }

    #[test]
    fn healthy_parts_are_read_before_retrying_bad_ones() {
        let mut dev = FakeDisk::new(8 * MB);
        dev.bad.push(MB + 4096..MB + 4096 + 512);
        let out = temp_path("order");
        cleanup(&out);
        run(&dev, &out, &fast_opts()).unwrap();
        let log = dev.log.lock().unwrap();
        // Pass 1 reads big chunks; once it hits the bad chunk it never re-reads
        // that chunk before reaching the end of the disk.
        let bad_chunk = log.iter().position(|&(o, _)| o == MB).unwrap();
        let last_pass1 = log.iter().position(|&(o, _)| o == 7 * MB).unwrap();
        assert!(bad_chunk < last_pass1);
        assert_eq!(
            log.iter()
                .filter(|&&(o, l)| o == MB && l as u64 == MB)
                .count(),
            1
        );
        drop(log);
        cleanup(&out);
    }

    #[test]
    fn flaky_ranges_are_recovered_by_later_passes() {
        let dev = FakeDisk::new(8 * MB)
            // fails once: pass 2 gets it
            .flaky(MB + 8192..MB + 8192 + 512, 1)
            // needs pass 3: failed by pass 1, 64 KB block, sector read, retry 1
            .flaky(4 * MB..4 * MB + 512, 4)
            // never works
            .flaky(6 * MB + 1024..6 * MB + 1536, 10_000);
        let out = temp_path("flaky");
        cleanup(&out);
        let opts = ImageOptions {
            retries: 3,
            ..fast_opts()
        };
        let sum = run(&dev, &out, &opts).unwrap();

        let mut expected = dev.data.clone();
        expected[(6 * MB + 1024) as usize..(6 * MB + 1536) as usize].fill(0);
        assert!(std::fs::read(&out).unwrap() == expected);
        assert_eq!(sum.bad_bytes, 512);
        assert_eq!(sum.unreadable_sectors, 1);
        assert!(sum.complete());
        cleanup(&out);

        // Without retries the 4-failure sector stays unreadable.
        let dev = FakeDisk::new(8 * MB).flaky(4 * MB..4 * MB + 512, 4);
        let opts = ImageOptions {
            retries: 0,
            ..fast_opts()
        };
        let sum = run(&dev, &out, &opts).unwrap();
        assert_eq!(sum.bad_bytes, 512);
        cleanup(&out);
    }

    #[test]
    fn map_file_lists_ranges_with_status() {
        let mut dev = FakeDisk::new(2 * MB);
        dev.bad.push(MB + 1024..MB + 2048);
        let out = temp_path("map");
        cleanup(&out);
        let sum = run(&dev, &out, &fast_opts()).unwrap();
        let text = std::fs::read_to_string(&sum.map_path).unwrap();
        assert!(text.contains("# current_pos"), "{}", text);
        assert!(text.contains("0x0  0x100400  +"), "{}", text);
        assert!(text.contains("0x100400  0x400  -"), "{}", text);
        assert!(text.contains("0x100800  0xFF800  +"), "{}", text);
        assert!(!sum.map_path.with_extension("map.tmp").exists());
        assert_eq!(sum.map_path, map_path(&out));
        cleanup(&out);
    }

    #[test]
    fn cancelled_run_resumes_from_the_map_without_rereading() {
        let dev = FakeDisk::new(8 * MB);
        let out = temp_path("resume");
        cleanup(&out);
        let cancel = AtomicBool::new(false);
        let sum = create_image(&dev, &out, &fast_opts(), &cancel, &mut |p| {
            if p.good_bytes >= 3 * MB {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert!(sum.cancelled && !sum.complete());
        assert!(sum.good_bytes >= 3 * MB && sum.good_bytes < 8 * MB);
        let done = sum.good_bytes;

        // Second run: same files, new device object that records its reads.
        let dev2 = FakeDisk::new(8 * MB);
        let sum2 = run(&dev2, &out, &fast_opts()).unwrap();
        assert!(sum2.resumed && sum2.complete());
        assert_eq!(sum2.good_bytes, 8 * MB);
        assert!(dev2.log.lock().unwrap().iter().all(|&(o, _)| o >= done));
        assert!(std::fs::read(&out).unwrap() == dev2.data);
        cleanup(&out);
    }

    #[test]
    fn resumes_from_a_hand_made_partial_map() {
        let mut dev = FakeDisk::new(4 * MB);
        dev.bad.push(3 * MB..3 * MB + 512);
        let out = temp_path("partial");
        cleanup(&out);
        let mut image = vec![0u8; 4 * MB as usize];
        image[..2 * MB as usize].copy_from_slice(&dev.data[..2 * MB as usize]);
        std::fs::write(&out, &image).unwrap();
        std::fs::write(
            map_path(&out),
            format!(
                "# comment\n0x200000  ?  1\n#  pos  size  status\n0x0  0x200000  +\n0x200000  0x{:X}  ?\n",
                2 * MB
            ),
        )
        .unwrap();

        let sum = run(&dev, &out, &fast_opts()).unwrap();
        assert!(sum.resumed && sum.complete());
        assert_eq!(sum.bad_bytes, 512);
        assert!(dev.log.lock().unwrap().iter().all(|&(o, _)| o >= 2 * MB));
        let mut expected = dev.data.clone();
        expected[(3 * MB) as usize..(3 * MB + 512) as usize].fill(0);
        assert!(std::fs::read(&out).unwrap() == expected);
        cleanup(&out);
    }

    #[test]
    fn existing_image_is_protected_unless_forced() {
        let dev = FakeDisk::new(MB);
        let out = temp_path("exists");
        cleanup(&out);
        std::fs::write(&out, b"keep me").unwrap();
        let err = run(&dev, &out, &fast_opts()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&out).unwrap(), b"keep me");

        let forced = ImageOptions {
            force: true,
            ..fast_opts()
        };
        let sum = run(&dev, &out, &forced).unwrap();
        assert!(!sum.resumed && sum.complete());
        assert!(std::fs::read(&out).unwrap() == dev.data);
        cleanup(&out);
    }

    #[test]
    fn resume_flag_needs_something_to_resume() {
        let dev = FakeDisk::new(MB);
        let out = temp_path("noresume");
        cleanup(&out);
        let opts = ImageOptions {
            resume: true,
            ..fast_opts()
        };
        let err = run(&dev, &out, &opts).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(!out.exists());
    }

    #[test]
    fn map_of_another_disk_is_rejected() {
        let out = temp_path("mismatch");
        cleanup(&out);
        run(&FakeDisk::new(MB), &out, &fast_opts()).unwrap();
        let err = run(&FakeDisk::new(2 * MB), &out, &fast_opts()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        cleanup(&out);
    }

    #[test]
    fn slow_reads_are_reported_and_skipped_ahead() {
        let mut dev = FakeDisk::new(4 * MB);
        dev.slow = vec![(2 * MB + 4096..2 * MB + 4608, Duration::from_millis(60))];
        let out = temp_path("slow");
        cleanup(&out);
        let opts = ImageOptions {
            slow_threshold: Duration::from_millis(30),
            ..fast_opts()
        };
        let sum = run(&dev, &out, &opts).unwrap();
        // Slow, but readable: nothing is lost and the whole image is right.
        assert!(sum.slow_events >= 1);
        assert!(!sum.slow_areas.is_empty());
        assert_eq!(sum.bad_bytes, 0);
        assert!(std::fs::read(&out).unwrap() == dev.data);
        let text = std::fs::read_to_string(&sum.map_path).unwrap();
        assert!(text.contains("# slow read: 0x200000"), "{}", text);
        // After the slow chunk the copy jumped ahead: the next chunk was not read
        // in pass 1 straight away, so a 64 KB block read (pass 2) exists.
        let log = dev.log.lock().unwrap();
        assert!(log.iter().any(|&(_, l)| l as u64 == TRIM_BLOCK));
        drop(log);
        cleanup(&out);
    }

    #[test]
    fn stops_with_saved_progress_when_the_source_disappears() {
        let mut dev = FakeDisk::new(8 * MB);
        dev.die_after = Some(3); // 3 chunks read, then nothing answers
        let out = temp_path("unplug");
        cleanup(&out);
        let opts = ImageOptions {
            probe_every: 2,
            ..fast_opts()
        };
        let err = run(&dev, &out, &opts).unwrap_err();
        assert!(err.to_string().contains("stopped responding"), "{}", err);
        let map = RescueMap::parse(&std::fs::read_to_string(map_path(&out)).unwrap()).unwrap();
        assert_eq!(map.bytes(Status::Finished), 3 * MB);

        // Plug it back in: the next run continues where it stopped.
        let dev2 = FakeDisk::new(8 * MB);
        let sum = run(&dev2, &out, &fast_opts()).unwrap();
        assert!(sum.resumed && sum.complete());
        assert!(std::fs::read(&out).unwrap() == dev2.data);
        cleanup(&out);
    }

    #[test]
    fn rescue_map_splits_and_merges_ranges() {
        let mut m = RescueMap::new(1000);
        m.set(100, 200, Status::Finished);
        m.set(300, 400, Status::Finished);
        m.set(200, 300, Status::Finished);
        assert_eq!(m.ranges_with(Status::Finished), vec![(100, 400)]);
        m.set(150, 250, Status::Bad);
        assert_eq!(
            m.ranges_with(Status::Finished),
            vec![(100, 150), (250, 400)]
        );
        assert_eq!(m.ranges_with(Status::Bad), vec![(150, 250)]);
        assert_eq!(m.bytes(Status::NonTried), 700);
        m.set(0, 1000, Status::NonTrimmed);
        assert_eq!(m.ranges().count(), 1);

        let mut m = RescueMap::new(1000);
        m.set(200, 300, Status::NonScraped);
        m.set_where(0, 500, Status::NonTried, Status::NonTrimmed);
        assert_eq!(
            m.ranges_with(Status::NonTrimmed),
            vec![(0, 200), (300, 500)]
        );
        assert_eq!(m.ranges_with(Status::NonScraped), vec![(200, 300)]);
        assert_eq!(m.first(Status::NonTried, 0), Some((500, 1000)));
        assert_eq!(m.first(Status::NonTrimmed, 100), Some((100, 200)));
        assert_eq!(m.first(Status::NonTrimmed, 200), Some((300, 500)));
        assert_eq!(m.first(Status::Bad, 0), None);
    }

    #[test]
    fn rescue_map_text_round_trips_and_rejects_garbage() {
        let mut m = RescueMap::new(0x2000);
        m.set(0x400, 0x600, Status::Bad);
        m.set(0x600, 0x1000, Status::Finished);
        let text = m.to_text((0x800, '-', 3), &[(0x10, 0x20, 1.5)], 512);
        assert!(text.contains("# slow read: 0x10 size 0x20 took 1.5s"));
        assert_eq!(RescueMap::parse(&text).unwrap(), m);
        // Decimal numbers and extra comments are fine (ddrescue style).
        let text = "# x\n0  ?  1\n0  4096  +\n4096  4096  -\n";
        let m = RescueMap::parse(text).unwrap();
        assert_eq!(m.total(), 8192);
        assert_eq!(m.bytes(Status::Bad), 4096);
        // Gap, bad status, bad number.
        assert!(RescueMap::parse("0 ? 1\n0 10 +\n20 10 +\n").is_err());
        assert!(RescueMap::parse("0 ? 1\n0 10 x\n").is_err());
        assert!(RescueMap::parse("0 ? 1\n0 zz +\n").is_err());
    }
}
