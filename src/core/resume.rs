//! Resuming interrupted scans.
//!
//! A deep scan of a big disk takes minutes to hours. While one runs, its
//! progress is saved now and then to a small checkpoint in the user's app-data
//! folder; after the app was closed, crashed, the scan was stopped or the PC
//! restarted, the same scan can continue where it left off.
//!
//! A checkpoint is two files named after the device:
//! - `<key>.orck`: the device's identity, the scan mode and options, how far the
//!   deep scan got (a byte offset) and the raw signature hits found before it.
//!   Rewritten (temp file + rename) every ~30 s and when the scan stops early.
//! - `<key>.orscan`: only for a combined scan, the file-system part's results,
//!   written once when it finishes. This is the normal scan file format, so the
//!   same reader and writer are used.
//!
//! Both are deleted when the scan completes or the user starts over, and
//! checkpoints older than [`MAX_AGE`] are cleaned up. Temporary shadow copies
//! (`snapshot:` sources) are never checkpointed: they are deleted when the
//! program ends, so there would be nothing to continue on.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::core::carver::{CarveState, Frag, Hit};
use crate::core::device::{open_device_reader, BlockDevice};
use crate::core::session::{
    bad, category_code, category_from, load_session, save_session, Dec, Enc, ScanSession,
};
use crate::core::types::{BusKind, DeviceInfo, RecoveredEntry, ScanMode, ScanOptions};

const MAGIC: &[u8; 8] = b"ORCKPT\0\0";
const VERSION: u32 = 1;
const FOOTER: u32 = 0x4B43_524F; // "ORCK"

/// Checkpoints not touched for this long are deleted.
pub const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// How often a running scan saves its progress.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(30);

/// Where checkpoints go and whether to continue from one.
#[derive(Debug, Clone)]
pub struct ResumeConfig {
    pub dir: PathBuf,
    /// Continue from a matching checkpoint (otherwise a scan starts over and
    /// replaces it as it makes progress).
    pub resume: bool,
    pub interval: Duration,
}

impl ResumeConfig {
    /// Checkpoints in the per-user app-data folder; `None` when it is unknown.
    pub fn in_state_dir(resume: bool) -> Option<Self> {
        Some(Self {
            dir: state_dir()?,
            resume,
            interval: DEFAULT_INTERVAL,
        })
    }
}

/// `%LOCALAPPDATA%\OpenRecover\resume` on Windows, `$XDG_STATE_HOME/openrecover/resume`
/// (default `~/.local/state/openrecover/resume`) elsewhere.
pub fn state_dir() -> Option<PathBuf> {
    Some(app_dir()?.join("resume"))
}

/// The per-user folder for what the app keeps between runs:
/// `%LOCALAPPDATA%\OpenRecover` or `$XDG_STATE_HOME/openrecover`.
pub fn app_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base).join("OpenRecover"))
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".local").join("state"))
            })?;
        Some(base.join("openrecover"))
    }
}

/// The subfolder used when the user picks where checkpoints go because the
/// usual folder is on the drive being scanned.
pub const CHOSEN_SUBFOLDER: &str = "OpenRecover-resume";

/// Where to keep checkpoints inside a folder the user picked.
pub fn chosen_dir(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|n| n == CHOSEN_SUBFOLDER) {
        picked.to_path_buf()
    } else {
        picked.join(CHOSEN_SUBFOLDER)
    }
}

/// Whether scans of this source can be resumed at all.
pub fn checkpointable(device: &DeviceInfo) -> bool {
    !device.id.starts_with("snapshot:")
}

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// A hash of what identifies the disk's contents layout and does not change
/// while it is used: the first sector (partition table or boot sector, minus
/// the exFAT fields that change on every mount), the GPT disk GUID, the ext2/3/4
/// UUID and an image file's modification time. 0 = nothing stable to go by.
pub fn fingerprint(info: &DeviceInfo, dev: &dyn BlockDevice) -> u64 {
    let mut h = FNV_BASIS;
    let mut any = false;
    if let Ok(mut s) = dev.read_at(0, 512) {
        if s.len() == 512 && s.iter().any(|&b| b != 0) {
            if &s[3..11] == b"EXFAT   " {
                // VolumeFlags and PercentInUse change as the volume is used.
                s[106..108].fill(0);
                s[112] = 0;
            }
            h = fnv(h, &s);
            any = true;
        }
    }
    let sector = u64::from(dev.sector_size().max(512));
    if let Ok(g) = dev.read_at(sector, 72) {
        if g.len() == 72 && &g[0..8] == b"EFI PART" {
            h = fnv(h, &g[56..72]);
            any = true;
        }
    }
    if let Ok(sb) = dev.read_at(1024, 128) {
        if sb.len() == 128 && sb[0x38] == 0x53 && sb[0x39] == 0xEF {
            h = fnv(h, &sb[0x68..0x78]);
            any = true;
        }
    }
    if info.bus_kind == BusKind::ImageFile {
        if let Some(t) = std::fs::metadata(&info.raw_device_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        {
            h = fnv(h, &t.as_secs().to_le_bytes());
            any = true;
        }
    }
    if any {
        h.max(1)
    } else {
        0
    }
}

/// What must be the same for a checkpoint to belong to a device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    id: String,
    display_name: String,
    volume_label: String,
    total_bytes: u64,
    base_offset: u64,
    part_length: u64,
    sector_size: u32,
    fingerprint: u64,
}

impl Identity {
    fn of(d: &DeviceInfo, fingerprint: u64) -> Self {
        Self {
            id: d.id.clone(),
            display_name: d.display_name.clone(),
            volume_label: d.volume_label.clone(),
            total_bytes: d.total_bytes,
            base_offset: d.base_offset,
            part_length: d.part_length,
            sector_size: d.sector_size,
            fingerprint,
        }
    }

    /// Same device: same size and layout, the same first-sector fingerprint
    /// (when both are known) and the same id. A physical disk may come back
    /// under another number after a restart (`phys:1` -> `phys:2`); it is
    /// still the same one when the fingerprint is known and the model is too.
    fn matches(&self, now: &Identity) -> bool {
        if self.total_bytes != now.total_bytes
            || self.base_offset != now.base_offset
            || self.part_length != now.part_length
            || self.sector_size != now.sector_size
        {
            return false;
        }
        if self.fingerprint != 0 && now.fingerprint != 0 && self.fingerprint != now.fingerprint {
            return false;
        }
        self.id == now.id
            || (self.id.starts_with("phys:")
                && now.id.starts_with("phys:")
                && self.fingerprint != 0
                && self.fingerprint == now.fingerprint
                && self.volume_label == now.volume_label)
    }
}

/// File name stem of a device's checkpoint.
fn key_for(d: &DeviceInfo, fingerprint: u64) -> String {
    let basis = if d.id.starts_with("phys:") && fingerprint != 0 {
        format!(
            "phys|{:016x}|{}|{}",
            fingerprint, d.total_bytes, d.volume_label
        )
    } else {
        format!("id|{}|{}", d.id, d.part_length)
    };
    format!("{:016x}", fnv(FNV_BASIS, basis.as_bytes()))
}

/// The scan settings that must be the same to continue a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OptsKey {
    mode: u8,
    include_existing: bool,
    free_space_only: bool,
    index_names: bool,
    old_records: bool,
    categories: Option<Vec<u8>>,
}

impl OptsKey {
    fn of(mode: ScanMode, o: &ScanOptions) -> Self {
        let categories = o.carve_categories.as_ref().map(|c| {
            let mut v: Vec<u8> = c.iter().map(|&c| category_code(c)).collect();
            v.sort_unstable();
            v.dedup();
            v
        });
        Self {
            mode: match mode {
                ScanMode::QuickTree => 0,
                ScanMode::DeepCarve => 1,
                ScanMode::Combined => 2,
            },
            include_existing: o.include_existing,
            free_space_only: o.free_space_only,
            index_names: o.index_names,
            old_records: o.old_records,
            categories,
        }
    }

    fn scan_mode(&self) -> ScanMode {
        match self.mode {
            1 => ScanMode::DeepCarve,
            2 => ScanMode::Combined,
            _ => ScanMode::QuickTree,
        }
    }
}

/// Everything in a checkpoint except the hits.
struct Header {
    ident: Identity,
    opts: OptsKey,
    saved_unix: u64,
    elapsed_secs: f64,
    next_offset: u64,
    carve_total: u64,
    /// Entries in the file-system part's results (`.orscan`); 0 without one.
    fs_entries: u64,
    hit_count: u64,
}

fn write_header<W: Write>(e: &mut Enc<W>, h: &Header) -> io::Result<()> {
    e.0.write_all(MAGIC)?;
    e.u32(VERSION)?;
    e.str(&h.ident.id)?;
    e.str(&h.ident.display_name)?;
    e.str(&h.ident.volume_label)?;
    e.u64(h.ident.total_bytes)?;
    e.u64(h.ident.base_offset)?;
    e.u64(h.ident.part_length)?;
    e.u32(h.ident.sector_size)?;
    e.u64(h.ident.fingerprint)?;
    e.u8(h.opts.mode)?;
    e.bool(h.opts.include_existing)?;
    e.bool(h.opts.free_space_only)?;
    // Bit 1 was added later: older checkpoints read as "off".
    e.u8(u8::from(h.opts.index_names) | (u8::from(h.opts.old_records) << 1))?;
    match &h.opts.categories {
        Some(c) => {
            e.u8(1)?;
            e.u8(c.len() as u8)?;
            for &x in c {
                e.u8(x)?;
            }
        }
        None => e.u8(0)?,
    }
    e.u64(h.saved_unix)?;
    e.u64(h.elapsed_secs.to_bits())?;
    e.u64(h.next_offset)?;
    e.u64(h.carve_total)?;
    e.u64(h.fs_entries)?;
    e.u64(h.hit_count)
}

fn read_header<R: Read>(d: &mut Dec<R>) -> io::Result<Header> {
    let mut magic = [0u8; 8];
    d.0.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(bad("not an OpenRecover checkpoint"));
    }
    let version = d.u32()?;
    if version != VERSION {
        return Err(bad("unsupported checkpoint version"));
    }
    let ident = Identity {
        id: d.str()?,
        display_name: d.str()?,
        volume_label: d.str()?,
        total_bytes: d.u64()?,
        base_offset: d.u64()?,
        part_length: d.u64()?,
        sector_size: d.u32()?,
        fingerprint: d.u64()?,
    };
    let mode = d.u8()?;
    let include_existing = d.bool()?;
    let free_space_only = d.bool()?;
    let names = d.u8()?;
    let (index_names, old_records) = (names & 1 != 0, names & 2 != 0);
    let categories = if d.u8()? == 1 {
        let n = d.u8()?;
        let mut v = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let c = d.u8()?;
            category_from(c)?; // rejects unknown codes
            v.push(c);
        }
        Some(v)
    } else {
        None
    };
    Ok(Header {
        ident,
        opts: OptsKey {
            mode,
            include_existing,
            free_space_only,
            index_names,
            old_records,
            categories,
        },
        saved_unix: d.u64()?,
        elapsed_secs: f64::from_bits(d.u64()?),
        next_offset: d.u64()?,
        carve_total: d.u64()?,
        fs_entries: d.u64()?,
        hit_count: d.u64()?,
    })
}

/// Hits carry `&'static str` names (file extension and result folder). Loaded
/// ones are mapped to one shared copy per distinct text, so a few dozen small
/// strings are kept for the life of the process.
fn intern(s: &str) -> io::Result<&'static str> {
    static POOL: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    if s.len() > 48 {
        return Err(bad("name too long"));
    }
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let pool = guard.get_or_insert_with(HashSet::new);
    if let Some(&known) = pool.get(s) {
        return Ok(known);
    }
    if pool.len() >= 1024 {
        return Err(bad("too many distinct names"));
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    pool.insert(leaked);
    Ok(leaked)
}

fn write_hit<W: Write>(e: &mut Enc<W>, h: &Hit) -> io::Result<()> {
    e.u64(h.0)?;
    e.str(h.1)?;
    e.str(h.2)?;
    e.u64(h.3)?;
    match &h.4 {
        Some(f) => {
            e.u8(2)?;
            e.u64(f.first_len)?;
            e.u32(f.rest.len() as u32)?;
            for &(off, len) in &f.rest {
                e.u64(off)?;
                e.u64(len)?;
            }
            Ok(())
        }
        None => e.u8(0),
    }
}

fn read_hit<R: Read>(d: &mut Dec<R>) -> io::Result<Hit> {
    let off = d.u64()?;
    let ext = intern(&d.str()?)?;
    let folder = intern(&d.str()?)?;
    let size = d.u64()?;
    let frag = match d.u8()? {
        // Checkpoints of 0.3.x: two pieces.
        1 => {
            let first_len = d.u64()?;
            Some(Frag::two(first_len, d.u64()?, size))
        }
        2 => {
            let first_len = d.u64()?;
            let n = d.u32()?;
            if n > 64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many pieces",
                ));
            }
            let rest = (0..n)
                .map(|_| Ok((d.u64()?, d.u64()?)))
                .collect::<io::Result<Vec<_>>>()?;
            Some(Frag { first_len, rest })
        }
        _ => None,
    };
    Ok((off, ext, folder, size, frag))
}

/// Has `write` fill a temporary file next to `path`, then renames it into
/// place: a crash or power loss leaves the old complete file, never a
/// half-written one.
fn write_atomic(path: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let result = write(&tmp)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&tmp)?
                .sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn ck_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{}.orck", key))
}

fn fs_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{}.orscan", key))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Saves the progress of one running scan.
pub(crate) struct Writer {
    dir: PathBuf,
    key: String,
    ident: Identity,
    opts: OptsKey,
    carve_total: u64,
    /// Seconds spent by earlier runs of this scan.
    prior_elapsed: f64,
    started: std::time::Instant,
    fs_entries: u64,
}

impl Writer {
    pub(crate) fn new(
        cfg: &ResumeConfig,
        device: &DeviceInfo,
        fingerprint: u64,
        mode: ScanMode,
        opts: &ScanOptions,
        carve_total: u64,
        prior_elapsed: f64,
    ) -> Self {
        Self {
            dir: cfg.dir.clone(),
            key: key_for(device, fingerprint),
            ident: Identity::of(device, fingerprint),
            opts: OptsKey::of(mode, opts),
            carve_total,
            prior_elapsed,
            started: std::time::Instant::now(),
            fs_entries: 0,
        }
    }

    /// A scan that continues a checkpoint keeps its file-system results file.
    pub(crate) fn set_fs_entries(&mut self, n: usize) {
        self.fs_entries = n as u64;
    }

    /// Forgets an older checkpoint of this device (a scan starting over).
    pub(crate) fn clear(&self) {
        remove_pair(&self.dir, &self.key);
    }

    /// Saves the file-system part's results of a combined scan, which is not
    /// repeated on resume. Must come before the first [`save_carve`](Self::save_carve).
    pub(crate) fn save_fs_stage(
        &mut self,
        device: &DeviceInfo,
        elapsed_secs: f64,
        warnings: &[String],
        entries: &[RecoveredEntry],
    ) -> io::Result<()> {
        write_atomic(&fs_path(&self.dir, &self.key), |tmp| {
            save_session(tmp, device, elapsed_secs, warnings, entries)
        })?;
        self.fs_entries = entries.len() as u64;
        Ok(())
    }

    /// Saves how far the deep scan got.
    pub(crate) fn save_carve(&self, state: &CarveState) -> io::Result<()> {
        let header = Header {
            ident: self.ident.clone(),
            opts: self.opts.clone(),
            saved_unix: unix_now(),
            elapsed_secs: self.prior_elapsed + self.started.elapsed().as_secs_f64(),
            next_offset: state.next_offset,
            carve_total: self.carve_total,
            fs_entries: self.fs_entries,
            hit_count: state.hits.len() as u64,
        };
        write_atomic(&ck_path(&self.dir, &self.key), |tmp| {
            let mut e = Enc(BufWriter::new(File::create(tmp)?));
            write_header(&mut e, &header)?;
            for h in &state.hits {
                write_hit(&mut e, h)?;
            }
            e.u32(FOOTER)?;
            e.0.flush()
        })
    }
}

/// A checkpoint that belongs to the device being scanned.
pub(crate) struct Loaded {
    pub(crate) state: CarveState,
    pub(crate) prior_elapsed: f64,
    /// The file-system part's results; present for combined scans.
    pub(crate) fs: Option<ScanSession>,
}

fn read_checkpoint(path: &Path) -> io::Result<(Header, Vec<Hit>)> {
    let mut d = Dec(BufReader::new(File::open(path)?));
    let h = read_header(&mut d)?;
    if h.next_offset > h.carve_total || h.hit_count > 500_000_000 {
        return Err(bad("implausible checkpoint"));
    }
    let mut hits = Vec::with_capacity(h.hit_count.min(5_000_000) as usize);
    for _ in 0..h.hit_count {
        let hit = read_hit(&mut d)?;
        if hit.0 >= h.next_offset {
            return Err(bad("hit beyond the saved offset"));
        }
        hits.push(hit);
    }
    if d.u32()? != FOOTER {
        return Err(bad("truncated checkpoint"));
    }
    Ok((h, hits))
}

/// Loads the checkpoint for `device` if there is one and it is for this very
/// device, mode and options. Anything else (missing, damaged, other device)
/// is `None`: the scan then simply starts over.
pub(crate) fn load(
    dir: &Path,
    device: &DeviceInfo,
    fingerprint: u64,
    mode: ScanMode,
    opts: &ScanOptions,
) -> Option<Loaded> {
    let key = key_for(device, fingerprint);
    let (h, hits) = read_checkpoint(&ck_path(dir, &key)).ok()?;
    if !h.ident.matches(&Identity::of(device, fingerprint)) || h.opts != OptsKey::of(mode, opts) {
        return None;
    }
    let fs = if mode == ScanMode::Combined {
        let s = load_session(&fs_path(dir, &key)).ok()?;
        if s.entries.len() as u64 != h.fs_entries {
            return None;
        }
        Some(s)
    } else {
        None
    };
    Some(Loaded {
        state: CarveState {
            next_offset: h.next_offset,
            hits,
        },
        prior_elapsed: h.elapsed_secs,
        fs,
    })
}

/// Describes a saved scan that can be continued.
#[derive(Debug, Clone)]
pub struct CheckpointInfo {
    pub path: PathBuf,
    pub device_name: String,
    pub mode: ScanMode,
    /// How much of the deep scan is done, 0.0..=1.0.
    pub fraction: f32,
    /// Files found so far (file-system part plus deep scan hits).
    pub found: usize,
    /// When it was saved, Unix seconds.
    pub saved_unix: u64,
    /// Scan time spent so far.
    pub elapsed_secs: f64,
}

impl CheckpointInfo {
    fn from_header(path: PathBuf, h: &Header) -> Self {
        Self {
            path,
            device_name: h.ident.display_name.clone(),
            mode: h.opts.scan_mode(),
            fraction: (h.next_offset as f64 / h.carve_total.max(1) as f64).clamp(0.0, 1.0) as f32,
            found: (h.fs_entries + h.hit_count) as usize,
            saved_unix: h.saved_unix,
            elapsed_secs: h.elapsed_secs,
        }
    }

    /// Deletes this checkpoint (the user chose to start over).
    pub fn discard(&self) {
        if let (Some(dir), Some(stem)) = (self.path.parent(), self.path.file_stem()) {
            remove_pair(dir, &stem.to_string_lossy());
        }
    }
}

fn remove_pair(dir: &Path, key: &str) {
    let _ = std::fs::remove_file(ck_path(dir, key));
    let _ = std::fs::remove_file(fs_path(dir, key));
}

/// The saved scan that [`run_scan_resumable`](crate::core::run_scan_resumable)
/// would continue for this device, mode and options, if any. Opens the device
/// briefly to compare its identity.
pub fn probe(
    dir: &Path,
    device: &DeviceInfo,
    mode: ScanMode,
    opts: &ScanOptions,
) -> Option<CheckpointInfo> {
    if mode == ScanMode::QuickTree || !checkpointable(device) {
        return None;
    }
    let dev = open_device_reader(device).ok()?;
    let fp = fingerprint(device, dev.as_ref());
    let key = key_for(device, fp);
    let path = ck_path(dir, &key);
    let mut d = Dec(BufReader::new(File::open(&path).ok()?));
    let h = read_header(&mut d).ok()?;
    if !h.ident.matches(&Identity::of(device, fp)) || h.opts != OptsKey::of(mode, opts) {
        return None;
    }
    if mode == ScanMode::Combined && !fs_path(dir, &key).is_file() {
        return None;
    }
    Some(CheckpointInfo::from_header(path, &h))
}

/// Every readable checkpoint in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<CheckpointInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<CheckpointInfo> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "orck"))
        .filter_map(|p| {
            let mut d = Dec(BufReader::new(File::open(&p).ok()?));
            let h = read_header(&mut d).ok()?;
            Some(CheckpointInfo::from_header(p, &h))
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.saved_unix));
    out
}

/// Deletes checkpoints not saved for `max_age`, and leftovers of interrupted
/// writes. Returns how many checkpoints were removed.
pub fn cleanup_old(dir: &Path, max_age: Duration) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let age = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .unwrap_or_default()
    };
    let mut removed = 0;
    for path in rd.filter_map(Result::ok).map(|e| e.path()) {
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
            continue;
        };
        match ext {
            "orck" if age(&path) > max_age => {
                remove_pair(dir, &stem);
                removed += 1;
            }
            // A scan file or half-written file whose checkpoint is gone.
            "orscan" | "tmp" => {
                let owner = stem.trim_end_matches(".orck").trim_end_matches(".orscan");
                if !ck_path(dir, owner).exists() && age(&path) > Duration::from_secs(24 * 3600) {
                    let _ = std::fs::remove_file(&path);
                }
            }
            _ => {}
        }
    }
    removed
}

/// "Stopped at 42%, 1,234 files found" style numbers are shown by the callers;
/// this is just the percentage.
pub fn percent(fraction: f32) -> u32 {
    (fraction * 100.0).floor().clamp(0.0, 100.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::carver::scan_carve_resumable;
    use crate::core::types::{
        EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, ScanEvent,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;

    const MIB: usize = 1024 * 1024;

    struct MemDev(Vec<u8>);
    impl BlockDevice for MemDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let o = offset as usize;
            if o >= self.0.len() {
                return Ok(Vec::new());
            }
            Ok(self.0[o..(o + len).min(self.0.len())].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.0.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    /// Cancels the scan when the reader asks for the block at `stop_at`, once
    /// the workers have finished every block before it. `searched` is the
    /// number of bytes the scan reports as searched (fed from its progress
    /// events); waiting for it, rather than for a fixed time, keeps the saved
    /// offset exact however busy the machine is.
    struct StopDev {
        inner: MemDev,
        stop_at: u64,
        cancel: Arc<AtomicBool>,
        searched: Arc<AtomicU64>,
    }
    impl BlockDevice for StopDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            if offset == self.stop_at && len == 2 * MIB {
                // Blocks are 2 MiB; a megabyte of slack covers float rounding.
                let want = self.stop_at - MIB as u64;
                let give_up = std::time::Instant::now() + Duration::from_secs(120);
                while self.searched.load(Ordering::Relaxed) < want
                    && std::time::Instant::now() < give_up
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                self.cancel.store(true, Ordering::Relaxed);
            }
            self.inner.read_at(offset, len)
        }
        fn total_size(&self) -> u64 {
            self.inner.total_size()
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    fn png() -> Vec<u8> {
        let mut p = b"\x89PNG\r\n\x1a\n".to_vec();
        p.extend_from_slice(&13u32.to_be_bytes());
        p.extend_from_slice(b"IHDR");
        p.extend_from_slice(&[0u8; 13]);
        p.extend_from_slice(&[0u8; 4]);
        p.extend_from_slice(&0u32.to_be_bytes());
        p.extend_from_slice(b"IEND");
        p.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        p
    }

    const PDF_AT: usize = 5 * MIB;
    const PDF_END: usize = 18 * MIB;

    /// 24 MiB: a PNG, a 13 MiB PDF with two PNGs inside it (one on each side of
    /// the 12 MiB mark), and another PNG after it.
    fn image() -> Vec<u8> {
        let mut d = vec![0u8; 24 * MIB];
        let p = png();
        d[PDF_AT..PDF_AT + 9].copy_from_slice(b"%PDF-1.7\n");
        for b in &mut d[PDF_AT + 9..PDF_END] {
            *b = b'x';
        }
        d[PDF_END..PDF_END + 7].copy_from_slice(b"\n%%EOF\n");
        for at in [MIB, 8 * MIB, 15 * MIB, 20 * MIB] {
            d[at..at + p.len()].copy_from_slice(&p);
        }
        d
    }

    fn device(path: &str, total: u64) -> DeviceInfo {
        DeviceInfo {
            id: format!("img:{}", path),
            display_name: "test.img (24 MB)".into(),
            mount_point: None,
            volume_label: "test.img".into(),
            fs_kind: FileSystemKind::Unknown,
            bus_kind: BusKind::ImageFile,
            is_removable: true,
            is_physical_partition: false,
            total_bytes: total,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: 0,
            raw_device_path: path.into(),
            physical_disk_number: None,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "openrecover_resume_{}_{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn cfg(dir: &Path, resume: bool) -> ResumeConfig {
        ResumeConfig {
            dir: dir.to_path_buf(),
            resume,
            interval: Duration::from_secs(3600),
        }
    }

    fn writer(dir: &Path, dev: &DeviceInfo, fp: u64, mode: ScanMode, opts: &ScanOptions) -> Writer {
        Writer::new(&cfg(dir, true), dev, fp, mode, opts, dev.total_bytes, 1.0)
    }

    fn plain(dev: Arc<dyn BlockDevice>) -> Vec<RecoveredEntry> {
        plain_from(dev, None)
    }

    fn plain_from(dev: Arc<dyn BlockDevice>, from: Option<CarveState>) -> Vec<RecoveredEntry> {
        scan_carve_resumable(
            &dev,
            &ScanOptions::default(),
            None,
            &AtomicBool::new(false),
            &mut |_| {},
            from,
            None,
        )
        .unwrap()
        .0
    }

    /// Runs a deep scan over `data` (continuing `from`) that is cancelled when
    /// it reaches `stop_at`, and returns the last state it saved.
    fn interrupted_state(data: Vec<u8>, stop_at: usize, from: Option<CarveState>) -> CarveState {
        let cancel = Arc::new(AtomicBool::new(false));
        let searched = Arc::new(AtomicU64::new(0));
        let total = data.len() as f64;
        let dev: Arc<dyn BlockDevice> = Arc::new(StopDev {
            inner: MemDev(data),
            stop_at: stop_at as u64,
            cancel: Arc::clone(&cancel),
            searched: Arc::clone(&searched),
        });
        let mut saved: Vec<CarveState> = Vec::new();
        let mut save = |s: &CarveState| saved.push(s.clone());
        scan_carve_resumable(
            &dev,
            &ScanOptions::default(),
            None,
            &cancel,
            &mut |ev: ScanEvent| {
                if let ScanEvent::Progress { fraction, .. } = ev {
                    searched.store((f64::from(fraction) * total) as u64, Ordering::Relaxed);
                }
            },
            from,
            Some((Duration::from_secs(3600), &mut save)),
        )
        .unwrap();
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!(
            saved.last().map(|s| s.next_offset),
            Some(stop_at as u64),
            "everything before the stop must be saved as searched"
        );
        saved.pop().expect("cancelling saves the progress")
    }

    #[test]
    fn checkpoint_round_trips_with_fragmented_hits() {
        let dir = temp_dir("roundtrip");
        let dev = device("a.img", 24 * MIB as u64);
        let state = CarveState {
            next_offset: 4 * MIB as u64,
            hits: vec![
                (512, "png", "PNG", 100, None),
                (
                    4096,
                    "jpg",
                    "JPG",
                    9000,
                    Some(Frag {
                        first_len: 4096,
                        rest: vec![(1_000_000, 4000), (2_000_000, 904)],
                    }),
                ),
            ],
        };
        let opts = ScanOptions::default();
        writer(&dir, &dev, 77, ScanMode::DeepCarve, &opts)
            .save_carve(&state)
            .unwrap();
        let l = load(&dir, &dev, 77, ScanMode::DeepCarve, &opts).unwrap();
        assert_eq!(format!("{:?}", l.state), format!("{:?}", state));
        assert!(l.prior_elapsed >= 1.0);
        assert!(l.fs.is_none());

        let info = list(&dir).into_iter().next().expect("one checkpoint");
        assert_eq!(info.found, 2);
        assert_eq!(percent(info.fraction), 16);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn checkpoint_of_another_device_or_scan_is_rejected() {
        let dir = temp_dir("mismatch");
        let dev = device("a.img", 24 * MIB as u64);
        let opts = ScanOptions {
            carve_categories: Some(vec![FileCategory::Images, FileCategory::Documents]),
            ..Default::default()
        };
        let state = CarveState {
            next_offset: 2 * MIB as u64,
            hits: Vec::new(),
        };
        writer(&dir, &dev, 5, ScanMode::DeepCarve, &opts)
            .save_carve(&state)
            .unwrap();
        let ok = |d: &DeviceInfo, fp, mode, o: &ScanOptions| load(&dir, d, fp, mode, o).is_some();

        assert!(ok(&dev, 5, ScanMode::DeepCarve, &opts));
        // Category order does not matter.
        let reordered = ScanOptions {
            carve_categories: Some(vec![FileCategory::Documents, FileCategory::Images]),
            ..Default::default()
        };
        assert!(ok(&dev, 5, ScanMode::DeepCarve, &reordered));

        // Different disk contents / size / layout / id.
        assert!(!ok(&dev, 6, ScanMode::DeepCarve, &opts));
        let mut other = dev.clone();
        other.total_bytes += 512;
        assert!(!ok(&other, 5, ScanMode::DeepCarve, &opts));
        let mut other = dev.clone();
        other.base_offset = 1 << 20;
        assert!(!ok(&other, 5, ScanMode::DeepCarve, &opts));
        let mut other = dev.clone();
        other.id = "img:b.img".into();
        assert!(!ok(&other, 5, ScanMode::DeepCarve, &opts));

        // Different mode or options.
        assert!(!ok(&dev, 5, ScanMode::Combined, &opts));
        assert!(!ok(&dev, 5, ScanMode::DeepCarve, &ScanOptions::default()));
        let free = ScanOptions {
            free_space_only: true,
            ..opts.clone()
        };
        assert!(!ok(&dev, 5, ScanMode::DeepCarve, &free));

        // A damaged file is ignored, not trusted.
        let file = ck_path(&dir, &key_for(&dev, 5));
        let mut bytes = std::fs::read(&file).unwrap();
        bytes.truncate(bytes.len() - 3);
        std::fs::write(&file, bytes).unwrap();
        assert!(!ok(&dev, 5, ScanMode::DeepCarve, &opts));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_physical_disk_renumbered_after_a_restart_is_still_found() {
        let mut a = device("x", 1000);
        a.id = "phys:1".into();
        a.volume_label = "Samsung SSD".into();
        let mut b = a.clone();
        b.id = "phys:3".into();
        assert_eq!(key_for(&a, 42), key_for(&b, 42));
        assert!(Identity::of(&a, 42).matches(&Identity::of(&b, 42)));
        // Not without a fingerprint, not for another model or fingerprint.
        assert!(!Identity::of(&a, 0).matches(&Identity::of(&b, 0)));
        b.volume_label = "Other".into();
        assert!(!Identity::of(&a, 42).matches(&Identity::of(&b, 42)));
        let mut c = a.clone();
        c.id = "phys:3".into();
        assert!(!Identity::of(&a, 42).matches(&Identity::of(&c, 43)));
        // Volumes are never matched by anything but their id.
        let mut v = a.clone();
        v.id = "vol:E".into();
        let mut w = v.clone();
        w.id = "vol:F".into();
        assert!(!Identity::of(&v, 42).matches(&Identity::of(&w, 42)));
    }

    #[test]
    fn temporary_snapshots_are_never_checkpointed() {
        let mut d = device("x", 1000);
        d.id = "snapshot:C:\\".into();
        assert!(!checkpointable(&d));
        let none = probe(
            Path::new("."),
            &d,
            ScanMode::DeepCarve,
            &ScanOptions::default(),
        );
        assert!(none.is_none());
        d.id = "vss:C:\\|\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy3".into();
        assert!(checkpointable(&d));
    }

    #[test]
    fn resumed_deep_scan_equals_an_uninterrupted_one() {
        let data = image();
        let full = plain(Arc::new(MemDev(data.clone())));
        assert_eq!(full.len(), 3, "PNG, PDF and the last PNG: {:?}", full);

        let state = interrupted_state(data.clone(), 12 * MIB, None);
        let w = state.next_offset as usize;
        assert!(
            w > PDF_AT && w < PDF_END && w <= 12 * MIB,
            "the PDF must run across the saved offset, got {}",
            w
        );
        assert!(state.hits.iter().any(|h| h.0 == PDF_AT as u64));

        // Through the file, as a restarted program would.
        let dir = temp_dir("equal");
        let dev = device("m.img", data.len() as u64);
        let opts = ScanOptions::default();
        writer(&dir, &dev, 9, ScanMode::DeepCarve, &opts)
            .save_carve(&state)
            .unwrap();
        let loaded = load(&dir, &dev, 9, ScanMode::DeepCarve, &opts).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();

        let resumed = plain_from(Arc::new(MemDev(data)), Some(loaded.state));
        assert_eq!(format!("{:?}", resumed), format!("{:?}", full));
        // The PDF is there once, whole, and nothing from inside it.
        let pdfs: Vec<_> = resumed.iter().filter(|e| e.ext == "pdf").collect();
        assert_eq!(pdfs.len(), 1);
        assert_eq!(pdfs[0].size, (PDF_END + 7 - PDF_AT) as u64);
        assert_eq!(pdfs[0].source, EntrySource::Carved(PDF_AT as u64));
        assert_eq!(resumed.iter().filter(|e| e.ext == "png").count(), 2);
    }

    /// Reads slowly, so a scan lasts long enough for timed saves to happen.
    struct SlowDev(MemDev);
    impl BlockDevice for SlowDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            if len == 2 * MIB {
                std::thread::sleep(Duration::from_millis(30));
            }
            self.0.read_at(offset, len)
        }
        fn total_size(&self) -> u64 {
            self.0.total_size()
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    #[test]
    fn progress_is_saved_while_the_scan_runs_and_never_runs_backwards() {
        let data = image();
        let full = plain(Arc::new(MemDev(data.clone())));
        let dev: Arc<dyn BlockDevice> = Arc::new(SlowDev(MemDev(data.clone())));
        let mut saved: Vec<CarveState> = Vec::new();
        let mut save = |s: &CarveState| saved.push(s.clone());
        let (entries, _) = scan_carve_resumable(
            &dev,
            &ScanOptions::default(),
            None,
            &AtomicBool::new(false),
            &mut |_| {},
            None,
            Some((Duration::ZERO, &mut save)),
        )
        .unwrap();
        // Saving does not change the result.
        assert_eq!(format!("{:?}", entries), format!("{:?}", full));
        // How many saves fit in depends on machine load; one is enough to check.
        assert!(!saved.is_empty(), "never saved");
        assert!(saved
            .windows(2)
            .all(|w| w[0].next_offset < w[1].next_offset));
        assert!(saved.iter().all(|s| s.next_offset <= data.len() as u64));
        // Any one of them is a valid place to continue from.
        let mid = saved[saved.len() / 2].clone();
        let rest = plain_from(Arc::new(MemDev(data)), Some(mid));
        assert_eq!(format!("{:?}", rest), format!("{:?}", full));
    }

    #[test]
    fn a_scan_can_be_stopped_and_resumed_more_than_once() {
        let data = image();
        let full = plain(Arc::new(MemDev(data.clone())));
        let first = interrupted_state(data.clone(), 8 * MIB, None);
        let second = interrupted_state(data.clone(), 16 * MIB, Some(first.clone()));
        assert!(second.next_offset > first.next_offset);
        let rest = plain_from(Arc::new(MemDev(data)), Some(second));
        assert_eq!(format!("{:?}", rest), format!("{:?}", full));
    }

    #[test]
    fn run_scan_resumable_continues_and_cleans_up() {
        let dir = temp_dir("e2e");
        let img = dir.join("disk.img");
        let data = image();
        std::fs::write(&img, &data).unwrap();
        let state_dir = dir.join("resume");
        let dev = device(&img.to_string_lossy(), data.len() as u64);
        let opts = ScanOptions::default();
        let no_cancel = AtomicBool::new(false);

        let finish = |ev: ScanEvent| match ev {
            ScanEvent::Finished {
                entries, warnings, ..
            } => (entries, warnings),
            other => panic!("scan failed: {:?}", other),
        };
        let (expected, _) = finish(crate::core::run_scan_with(
            &dev,
            ScanMode::DeepCarve,
            &opts,
            &no_cancel,
            &mut |_| {},
        ));
        assert_eq!(expected.len(), 3);

        // A checkpoint as an earlier, interrupted run would have left it.
        let reader = open_device_reader(&dev).unwrap();
        let fp = fingerprint(&dev, reader.as_ref());
        assert_ne!(fp, 0);
        let state = interrupted_state(data, 12 * MIB, None);
        writer(&state_dir, &dev, fp, ScanMode::DeepCarve, &opts)
            .save_carve(&state)
            .unwrap();
        let info = probe(&state_dir, &dev, ScanMode::DeepCarve, &opts).expect("offered");
        assert_eq!(info.mode, ScanMode::DeepCarve);
        assert!(info.fraction > 0.2 && info.fraction < 0.6);
        // A scan with other options is not offered it.
        let photos = ScanOptions {
            carve_categories: Some(vec![FileCategory::Images]),
            ..Default::default()
        };
        assert!(probe(&state_dir, &dev, ScanMode::DeepCarve, &photos).is_none());

        let (resumed, warnings) = finish(crate::core::run_scan_resumable(
            &dev,
            ScanMode::DeepCarve,
            &opts,
            Some(&cfg(&state_dir, true)),
            &no_cancel,
            &mut |_| {},
        ));
        assert_eq!(format!("{:?}", resumed), format!("{:?}", expected));
        assert!(warnings.iter().all(|w| !w.contains("stopped early")));
        assert!(
            probe(&state_dir, &dev, ScanMode::DeepCarve, &opts).is_none(),
            "a finished scan leaves no checkpoint"
        );
        assert!(list(&state_dir).is_empty());

        // The disk changed since: the checkpoint no longer applies.
        writer(&state_dir, &dev, fp, ScanMode::DeepCarve, &opts)
            .save_carve(&state)
            .unwrap();
        let mut grown = dev.clone();
        grown.total_bytes += 4096;
        assert!(probe(&state_dir, &grown, ScanMode::DeepCarve, &opts).is_none());

        // Starting over ignores it and replaces it.
        let (fresh, _) = finish(crate::core::run_scan_resumable(
            &dev,
            ScanMode::DeepCarve,
            &opts,
            Some(&cfg(&state_dir, false)),
            &no_cancel,
            &mut |_| {},
        ));
        assert_eq!(format!("{:?}", fresh), format!("{:?}", expected));
        assert!(list(&state_dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn combined_scan_resumes_without_repeating_the_file_system_part() {
        let dir = temp_dir("combined");
        let img = dir.join("disk.img");
        let data = image();
        std::fs::write(&img, &data).unwrap();
        let state_dir = dir.join("resume");
        let dev = device(&img.to_string_lossy(), data.len() as u64);
        let opts = ScanOptions::default();
        let reader = open_device_reader(&dev).unwrap();
        let fp = fingerprint(&dev, reader.as_ref());

        // The file-system part found a named copy of the first PNG, then the
        // scan was interrupted in the deep scan.
        let named = RecoveredEntry {
            id: 1,
            rel_path: "Photos/holiday.png".into(),
            ext: "png".into(),
            size: png().len() as u64,
            modified_unix: 0,
            fs_kind: FileSystemKind::Ntfs,
            health: FileHealth::Intact,
            category: FileCategory::Images,
            source: EntrySource::Mft(7),
            payload: FilePayload::Extents {
                runs: vec![(Some(MIB as u64), png().len() as u64)],
                unit_bytes: 1,
                file_size: png().len() as u64,
                compressed: false,
                compression_unit_bytes: 0,
            },
        };
        let mut w = writer(&state_dir, &dev, fp, ScanMode::Combined, &opts);
        w.save_fs_stage(&dev, 3.0, &["from the first run".to_string()], &[named])
            .unwrap();
        w.save_carve(&interrupted_state(data, 12 * MIB, None))
            .unwrap();

        let info = probe(&state_dir, &dev, ScanMode::Combined, &opts).expect("offered");
        assert_eq!(info.mode, ScanMode::Combined);
        assert!(info.found >= 1);
        // Without its file-system results a deep-only scan cannot use it.
        assert!(probe(&state_dir, &dev, ScanMode::DeepCarve, &opts).is_none());

        let ev = crate::core::run_scan_resumable(
            &dev,
            ScanMode::Combined,
            &opts,
            Some(&cfg(&state_dir, true)),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let ScanEvent::Finished {
            entries,
            warnings,
            elapsed_secs,
        } = ev
        else {
            panic!("scan failed");
        };
        let names: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert!(names.contains(&"Photos/holiday.png"), "{:?}", names);
        // The carved copy of that PNG is hidden, the other files are there.
        assert_eq!(entries.iter().filter(|e| e.ext == "png").count(), 2 + 1 - 1);
        assert_eq!(entries.iter().filter(|e| e.ext == "pdf").count(), 1);
        assert!(warnings.iter().any(|w| w == "from the first run"));
        assert!(elapsed_secs >= 1.0);
        assert!(list(&state_dir).is_empty());
        assert!(!fs_path(&state_dir, &key_for(&dev, fp)).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_checkpoints_are_cleaned_up_and_new_ones_kept() {
        let dir = temp_dir("cleanup");
        let dev = device("a.img", 1 << 20);
        let state = CarveState {
            next_offset: 512,
            hits: Vec::new(),
        };
        let mut keys = Vec::new();
        for (i, age_days) in [40u64, 1].into_iter().enumerate() {
            let mut d = dev.clone();
            d.id = format!("img:{}", i);
            writer(&dir, &d, 1, ScanMode::DeepCarve, &ScanOptions::default())
                .save_carve(&state)
                .unwrap();
            let key = key_for(&d, 1);
            let when = SystemTime::now() - Duration::from_secs(age_days * 24 * 3600);
            File::options()
                .write(true)
                .open(ck_path(&dir, &key))
                .unwrap()
                .set_modified(when)
                .unwrap();
            keys.push(key);
        }
        // Scan results of the stale one, and a leftover temp file.
        std::fs::write(fs_path(&dir, &keys[0]), b"x").unwrap();
        let tmp = dir.join("0123.orck.tmp");
        std::fs::write(&tmp, b"x").unwrap();
        File::options()
            .write(true)
            .open(&tmp)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3 * 24 * 3600))
            .unwrap();

        assert_eq!(cleanup_old(&dir, MAX_AGE), 1);
        assert!(!ck_path(&dir, &keys[0]).exists());
        assert!(!fs_path(&dir, &keys[0]).exists());
        assert!(ck_path(&dir, &keys[1]).exists());
        assert!(!tmp.exists());
        assert_eq!(list(&dir).len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
