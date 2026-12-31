//! Virtual RAID: the disks (or images) of an array read as the one volume
//! they make up, so a NAS or RAID set whose controller or system is gone can
//! still be scanned. Supports spanning (JBOD), RAID 0, RAID 1 and RAID 5 with
//! the four usual parity layouts; RAID 5 with one disk missing is rebuilt
//! from the others. Linux software RAID (md, the kind most NAS boxes use)
//! describes itself in a superblock on each disk, which [`detect_md`] reads.
//!
//! Nothing is written to the members. An array is named by a spec string such
//! as `raid5:64k:ls:/dev/sdb,/dev/sdc,missing`, which is also its device id.

use std::io;
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::types::{format_bytes, BusKind, DeviceInfo, FileSystemKind};

/// How the array spreads its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The members one after another.
    Span,
    /// RAID 0: chunks taken in turn from each member.
    Stripe,
    /// RAID 1: every member holds the same data.
    Mirror,
    /// RAID 5: chunks in turn, one chunk per row holding the rows' parity.
    Parity(Layout),
}

/// Where RAID 5 puts the parity chunk of a row and where the data goes on
/// from (the names and numbers Linux md uses).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    LeftAsymmetric,
    RightAsymmetric,
    /// md's default.
    LeftSymmetric,
    RightSymmetric,
}

impl Layout {
    fn from_md(n: u32) -> Option<Self> {
        Some(match n {
            0 => Self::LeftAsymmetric,
            1 => Self::RightAsymmetric,
            2 => Self::LeftSymmetric,
            3 => Self::RightSymmetric,
            _ => return None,
        })
    }

    fn code(self) -> &'static str {
        match self {
            Self::LeftAsymmetric => "la",
            Self::RightAsymmetric => "ra",
            Self::LeftSymmetric => "ls",
            Self::RightSymmetric => "rs",
        }
    }
}

/// An array: its level, chunk size, where the data starts on each member and
/// the members in order (`None` for one that is missing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidSpec {
    pub level: Level,
    pub chunk: u64,
    /// Bytes at the start of each member before the array's data (md keeps
    /// its superblock there).
    pub data_offset: u64,
    /// Bytes of each member that belong to the array; 0 = all of it.
    pub member_size: u64,
    pub members: Vec<Option<String>>,
}

const PREFIX: &str = "raid";

/// Parses a size such as `64k`, `1m`, `512` (bytes) or `128s` (sectors).
fn parse_size(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    let (num, mul) = match t.chars().last()? {
        'k' => (&t[..t.len() - 1], 1024),
        'm' => (&t[..t.len() - 1], 1 << 20),
        's' => (&t[..t.len() - 1], 512),
        _ => (t.as_str(), 1),
    };
    num.parse::<u64>().ok()?.checked_mul(mul)
}

fn size_text(n: u64) -> String {
    if n > 0 && n.is_multiple_of(1 << 20) {
        format!("{}m", n >> 20)
    } else if n > 0 && n.is_multiple_of(1024) {
        format!("{}k", n >> 10)
    } else {
        n.to_string()
    }
}

/// A member's path without the comma that separates members.
fn escape(path: &str) -> String {
    if path.contains(',') || path.contains("%2C") || path.contains("%25") {
        path.replace('%', "%25").replace(',', "%2C")
    } else {
        path.to_string()
    }
}

fn unescape(path: &str) -> String {
    path.replace("%2C", ",").replace("%25", "%")
}

impl RaidSpec {
    /// Reads a spec: `<level>:<chunk>[:<layout>][@<data offset>[+<member size>]]:<members>`,
    /// e.g. `raid5:64k:ls:a.img,b.img,missing`, `raid0:128k:a.img,b.img`,
    /// `raid1:a.img,b.img`, `span:a.img,b.img`, `raid5:512k:ls@1m:...`.
    /// A comma in a member's path is written `%2C`.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut tokens = spec.split(':');
        let mut offsets = None;
        let level_text = take(&mut tokens, &mut offsets)?.to_ascii_lowercase();
        let level_text = level_text
            .strip_prefix(PREFIX)
            .unwrap_or(&level_text)
            .to_string();
        let (level, chunk) = match level_text.as_str() {
            "span" | "jbod" => (Level::Span, 0),
            "1" => (Level::Mirror, 0),
            "0" | "5" => {
                let chunk_text = take(&mut tokens, &mut offsets)?;
                let chunk = parse_size(chunk_text)
                    .filter(|&c| c >= 512 && c.is_power_of_two())
                    .ok_or_else(|| format!("bad chunk size: {chunk_text}"))?;
                if level_text == "0" {
                    (Level::Stripe, chunk)
                } else {
                    let layout = match take(&mut tokens, &mut offsets)?
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "la" | "left-asymmetric" => Layout::LeftAsymmetric,
                        "ra" | "right-asymmetric" => Layout::RightAsymmetric,
                        "ls" | "left-symmetric" => Layout::LeftSymmetric,
                        "rs" | "right-symmetric" => Layout::RightSymmetric,
                        other => return Err(format!("bad parity layout: {other}")),
                    };
                    (Level::Parity(layout), chunk)
                }
            }
            other => return Err(format!("unknown RAID level: {other}")),
        };
        // The members are the rest, rejoined: a Windows path holds a colon.
        let rest = tokens.collect::<Vec<_>>().join(":");
        let members: Vec<Option<String>> = rest
            .split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| (!m.eq_ignore_ascii_case("missing")).then(|| unescape(m)))
            .collect();
        let (data_offset, member_size) = offsets.unwrap_or((0, 0));
        let spec = Self {
            level,
            chunk,
            data_offset,
            member_size,
            members,
        };
        spec.check()?;
        Ok(spec)
    }

    fn check(&self) -> Result<(), String> {
        let present = self.members.iter().flatten().count();
        let needed = match self.level {
            Level::Span | Level::Stripe => self.members.len(),
            Level::Mirror => 1,
            Level::Parity(_) => self.members.len().saturating_sub(1),
        };
        let min = match self.level {
            Level::Parity(_) => 3,
            Level::Span => 1,
            _ => 2,
        };
        if self.members.len() < min {
            return Err(format!("at least {min} members are needed"));
        }
        let striped = matches!(self.level, Level::Stripe | Level::Parity(_));
        if striped && self.chunk < 512 {
            return Err(format!("bad chunk size: {}", self.chunk));
        }
        if present < needed {
            return Err("too many members are missing to read the array".to_string());
        }
        Ok(())
    }

    /// The spec as a string [`RaidSpec::parse`] reads back.
    pub fn to_spec(&self) -> String {
        let members = self
            .members
            .iter()
            .map(|m| m.as_deref().map_or("missing".to_string(), escape))
            .collect::<Vec<_>>()
            .join(",");
        let offsets = if self.data_offset > 0 || self.member_size > 0 {
            format!(
                "@{}+{}",
                size_text(self.data_offset),
                size_text(self.member_size)
            )
        } else {
            String::new()
        };
        match self.level {
            Level::Span => format!("span{offsets}:{members}"),
            Level::Mirror => format!("raid1{offsets}:{members}"),
            Level::Stripe => format!("raid0:{}{offsets}:{members}", size_text(self.chunk)),
            Level::Parity(l) => format!(
                "raid5:{}:{}{offsets}:{members}",
                size_text(self.chunk),
                l.code()
            ),
        }
    }

    /// A short description, as `RAID 5, 3 disks, 64 KB chunks`.
    pub fn describe(&self) -> String {
        let n = self.members.len();
        match self.level {
            Level::Span => format!("JBOD, {n} disks"),
            Level::Mirror => format!("RAID 1, {n} disks"),
            Level::Stripe => format!("RAID 0, {n} disks, {} chunks", format_bytes(self.chunk)),
            Level::Parity(_) => format!("RAID 5, {n} disks, {} chunks", format_bytes(self.chunk)),
        }
    }
}

/// The next part of a spec; an `@<offset>[+<size>]` on it is kept in `offsets`.
fn take<'a>(
    tokens: &mut std::str::Split<'a, char>,
    offsets: &mut Option<(u64, u64)>,
) -> Result<&'a str, String> {
    let t = tokens.next().ok_or("missing members")?;
    match t.split_once('@') {
        Some((head, tail)) => {
            *offsets = Some(parse_offsets(tail).ok_or_else(|| format!("bad offset: {tail}"))?);
            Ok(head)
        }
        None => Ok(t),
    }
}

fn parse_offsets(text: &str) -> Option<(u64, u64)> {
    let (off, size) = text.split_once('+').unwrap_or((text, "0"));
    Some((parse_size(off)?, parse_size(size)?))
}

/// The array as one readable device.
pub struct RaidDevice {
    spec: RaidSpec,
    members: Vec<Option<Arc<dyn BlockDevice>>>,
    /// Bytes of each member that hold array data (after `data_offset`).
    member_len: u64,
    total: u64,
    sector: u32,
}

impl RaidDevice {
    pub fn new(spec: RaidSpec, members: Vec<Option<Arc<dyn BlockDevice>>>) -> io::Result<Self> {
        spec.check()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let usable = |m: &Arc<dyn BlockDevice>| m.total_size().saturating_sub(spec.data_offset);
        let sizes: Vec<u64> = members.iter().flatten().map(usable).collect();
        let mut member_len = sizes.iter().copied().min().unwrap_or(0);
        if spec.member_size > 0 {
            member_len = member_len.min(spec.member_size);
        }
        if spec.chunk > 0 {
            member_len -= member_len % spec.chunk;
        }
        let n = members.len() as u64;
        let total = match spec.level {
            Level::Span => {
                if members.iter().any(Option::is_none) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a spanned array needs all of its disks",
                    ));
                }
                sizes.iter().sum()
            }
            Level::Stripe => member_len * n,
            Level::Mirror => member_len,
            Level::Parity(_) => member_len * (n - 1),
        };
        let sector = members
            .iter()
            .flatten()
            .map(|m| m.sector_size())
            .max()
            .unwrap_or(512);
        Ok(Self {
            spec,
            members,
            member_len,
            total,
            sector,
        })
    }

    fn member(&self, i: usize) -> Option<&Arc<dyn BlockDevice>> {
        self.members.get(i)?.as_ref()
    }

    /// Reads `len` bytes of member `i` at `off` (after its data offset), or
    /// rebuilds them from the other members of a RAID 5 row when it is missing.
    fn read_member(&self, i: usize, off: u64, len: usize) -> io::Result<Vec<u8>> {
        if let Some(m) = self.member(i) {
            let mut b = m.read_at(self.spec.data_offset + off, len)?;
            b.resize(len, 0);
            return Ok(b);
        }
        // Every other member, parity included, XORed together.
        let mut out = vec![0u8; len];
        for (j, m) in self.members.iter().enumerate() {
            if j == i {
                continue;
            }
            let m = m.as_ref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "two members of the array are missing",
                )
            })?;
            let b = m.read_at(self.spec.data_offset + off, len)?;
            for (o, x) in out.iter_mut().zip(b) {
                *o ^= x;
            }
        }
        Ok(out)
    }

    /// The member and its offset holding array byte `off`, and how many bytes
    /// from there are in the same chunk.
    fn locate(&self, off: u64) -> (usize, u64, u64) {
        let n = self.members.len() as u64;
        match self.spec.level {
            Level::Span => {
                let mut start = 0;
                for (i, m) in self.members.iter().enumerate() {
                    let size = m
                        .as_ref()
                        .map_or(0, |m| m.total_size().saturating_sub(self.spec.data_offset));
                    if off < start + size {
                        return (i, off - start, start + size - off);
                    }
                    start += size;
                }
                (0, off, 0)
            }
            Level::Mirror => {
                let i = self.members.iter().position(Option::is_some).unwrap_or(0);
                (i, off, self.member_len - off)
            }
            Level::Stripe => {
                let c = self.spec.chunk;
                let k = off / c;
                ((k % n) as usize, (k / n) * c + off % c, c - off % c)
            }
            Level::Parity(layout) => {
                let c = self.spec.chunk;
                let k = off / c;
                let row = k / (n - 1);
                let d = k % (n - 1);
                let parity = match layout {
                    Layout::LeftAsymmetric | Layout::LeftSymmetric => n - 1 - row % n,
                    Layout::RightAsymmetric | Layout::RightSymmetric => row % n,
                };
                let disk = match layout {
                    Layout::LeftAsymmetric | Layout::RightAsymmetric => {
                        if d < parity {
                            d
                        } else {
                            d + 1
                        }
                    }
                    Layout::LeftSymmetric | Layout::RightSymmetric => (parity + 1 + d) % n,
                };
                (disk as usize, row * c + off % c, c - off % c)
            }
        }
    }
}

impl BlockDevice for RaidDevice {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        if offset >= self.total {
            return Ok(Vec::new());
        }
        let len = (len as u64).min(self.total - offset) as usize;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let at = offset + out.len() as u64;
            let (i, member_off, room) = self.locate(at);
            let take = (room as usize).min(len - out.len());
            if take == 0 {
                break;
            }
            out.extend(self.read_member(i, member_off, take)?);
        }
        Ok(out)
    }

    fn total_size(&self) -> u64 {
        self.total
    }

    fn sector_size(&self) -> u32 {
        self.sector
    }

    fn unreadable_sectors(&self) -> u64 {
        self.members
            .iter()
            .flatten()
            .map(|m| m.unreadable_sectors())
            .sum()
    }
}

/// The device entry for an array, to scan like any other source.
pub fn device_info(spec: &RaidSpec, total: u64) -> DeviceInfo {
    let id = spec.to_spec();
    DeviceInfo {
        display_name: format!("{} ({})", spec.describe(), format_bytes(total)),
        mount_point: None,
        volume_label: spec.describe(),
        fs_kind: FileSystemKind::Unknown,
        bus_kind: BusKind::Virtual,
        is_removable: false,
        is_physical_partition: false,
        total_bytes: total,
        free_bytes: 0,
        sector_size: 512,
        base_offset: 0,
        part_length: 0,
        raw_device_path: id.clone(),
        physical_disk_number: None,
        id,
    }
}

/// Whether a device id names a virtual array.
pub fn is_raid_id(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    ["raid0:", "raid1:", "raid1@", "raid5:", "span:", "span@"]
        .iter()
        .any(|p| l.starts_with(p))
}

/// Opens the array `spec` names, each member through `open`.
pub fn open(
    spec: &str,
    open: &dyn Fn(&str) -> io::Result<Arc<dyn BlockDevice>>,
) -> io::Result<Arc<dyn BlockDevice>> {
    let spec = RaidSpec::parse(spec).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let members = spec
        .members
        .iter()
        .map(|m| m.as_deref().map(open).transpose())
        .collect::<io::Result<Vec<_>>>()?;
    Ok(Arc::new(RaidDevice::new(spec, members)?))
}

// ============================== Linux md ==============================

const MD_MAGIC: u32 = 0xa92b_4efc;

/// What one member's md superblock (version 1.x) says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdMember {
    pub set_uuid: [u8; 16],
    pub name: String,
    pub level: i32,
    pub layout: u32,
    pub chunk: u64,
    pub raid_disks: u32,
    /// Position in the array; `None` for a spare or failed disk.
    pub role: Option<u32>,
    pub data_offset: u64,
    /// Bytes of the member used by the array.
    pub size: u64,
    pub events: u64,
}

/// The md superblock of a member, read from where versions 1.1 (start),
/// 1.2 (4 KB in) and 1.0 (near the end) keep it.
pub fn read_md(dev: &dyn BlockDevice) -> Option<MdMember> {
    let total = dev.total_size();
    let end = total.checked_sub(8192).map(|o| o & !4095);
    [Some(0), Some(4096), end]
        .into_iter()
        .flatten()
        .find_map(|at| parse_md(&dev.read_at(at, 4096).ok()?))
}

fn parse_md(b: &[u8]) -> Option<MdMember> {
    if b.len() < 512 {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    if u32_at(0) != MD_MAGIC || u32_at(4) != 1 {
        return None;
    }
    let dev_number = u32_at(160) as usize;
    let max_dev = u32_at(220) as usize;
    let role_at = 256 + dev_number * 2;
    let role = (dev_number < max_dev && role_at + 2 <= b.len())
        .then(|| u16::from_le_bytes([b[role_at], b[role_at + 1]]))
        .filter(|&r| r < 0xFFFE)
        .map(u32::from);
    let name_end = b[32..64].iter().position(|&c| c == 0).unwrap_or(32);
    Some(MdMember {
        set_uuid: b[16..32].try_into().unwrap(),
        name: String::from_utf8_lossy(&b[32..32 + name_end]).into_owned(),
        level: u32_at(72) as i32,
        layout: u32_at(76),
        chunk: u64::from(u32_at(88)) * 512,
        raid_disks: u32_at(92),
        role,
        data_offset: u64_at(128).saturating_mul(512),
        size: u64_at(80).saturating_mul(512),
        events: u64_at(200),
    })
}

/// The array that md members `paths` (read through `open`) belong to, with
/// each in its place and a missing one left out; `None` when they hold no md
/// superblocks, belong to different arrays, or use a level not read here.
pub fn detect_md(
    paths: &[String],
    open: &dyn Fn(&str) -> io::Result<Arc<dyn BlockDevice>>,
) -> Result<RaidSpec, String> {
    let mut found: Vec<(String, MdMember)> = Vec::new();
    for p in paths {
        let dev = open(p).map_err(|e| format!("{p}: {e}"))?;
        let md = read_md(dev.as_ref()).ok_or_else(|| format!("{p}: no md RAID superblock"))?;
        found.push((p.clone(), md));
    }
    let first = found.first().ok_or("no disks given")?.1.clone();
    if found.iter().any(|(_, m)| m.set_uuid != first.set_uuid) {
        return Err("the disks belong to different arrays".to_string());
    }
    let level = match first.level {
        -1 => Level::Span,
        0 => Level::Stripe,
        1 => Level::Mirror,
        4 => Level::Parity(Layout::LeftAsymmetric),
        5 => Level::Parity(
            Layout::from_md(first.layout).ok_or(format!("unknown layout {}", first.layout))?,
        ),
        l => return Err(format!("RAID level {l} is not supported")),
    };
    if first.level == 4 {
        return Err("RAID level 4 is not supported".to_string());
    }
    // md itself allows 384 members at most.
    if first.raid_disks > 384 {
        return Err(format!(
            "{} members: a damaged superblock",
            first.raid_disks
        ));
    }
    let mut members = vec![None; first.raid_disks as usize];
    for (p, m) in &found {
        if let Some(slot) = m.role.and_then(|r| members.get_mut(r as usize)) {
            // A disk that dropped out earlier has fewer events: keep the newest.
            if slot.as_ref().is_none_or(|(_, e)| *e < m.events) {
                *slot = Some((p.clone(), m.events));
            }
        }
    }
    let spec = RaidSpec {
        level,
        chunk: if matches!(level, Level::Stripe | Level::Parity(_)) {
            first.chunk
        } else {
            0
        },
        data_offset: first.data_offset,
        member_size: first.size,
        members: members.into_iter().map(|m| m.map(|(p, _)| p)).collect(),
    };
    spec.check()?;
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn content(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    /// Splits `data` into RAID 5 members the way md writes them.
    fn split_raid5(data: &[u8], n: usize, chunk: usize, layout: Layout) -> Vec<Vec<u8>> {
        let rows = data.len() / chunk / (n - 1);
        let mut disks = vec![vec![0u8; rows * chunk]; n];
        let spec = RaidSpec {
            level: Level::Parity(layout),
            chunk: chunk as u64,
            data_offset: 0,
            member_size: 0,
            members: vec![Some(String::new()); n],
        };
        let members: Vec<Option<Arc<dyn BlockDevice>>> = (0..n)
            .map(|_| Some(Arc::new(MemDev(vec![0; rows * chunk])) as Arc<dyn BlockDevice>))
            .collect();
        let dev = RaidDevice::new(spec, members).unwrap();
        for (k, piece) in data.chunks(chunk).enumerate() {
            let (disk, off, _) = dev.locate((k * chunk) as u64);
            disks[disk][off as usize..off as usize + chunk].copy_from_slice(piece);
        }
        for row in 0..rows {
            let at = row * chunk;
            // The disk no data went to in this row holds the parity.
            let used: Vec<usize> = (0..n - 1)
                .map(|d| dev.locate(((row * (n - 1) + d) * chunk) as u64).0)
                .collect();
            let p = (0..n).find(|i| !used.contains(i)).unwrap();
            for b in 0..chunk {
                disks[p][at + b] = (0..n)
                    .filter(|&i| i != p)
                    .fold(0, |x, i| x ^ disks[i][at + b]);
            }
        }
        disks
    }

    fn open_mem(disks: Vec<Vec<u8>>, missing: Option<usize>) -> Vec<Option<Arc<dyn BlockDevice>>> {
        disks
            .into_iter()
            .enumerate()
            .map(|(i, d)| (Some(i) != missing).then(|| Arc::new(MemDev(d)) as Arc<dyn BlockDevice>))
            .collect()
    }

    #[test]
    fn md_left_symmetric_places_parity_as_md_does() {
        // md's left-symmetric: parity on the last disk in row 0, then moving left;
        // data starts on the disk after the parity.
        let spec = RaidSpec::parse("raid5:4k:ls:a,b,c").unwrap();
        let members = open_mem(vec![vec![0; 64 << 10]; 3], None);
        let dev = RaidDevice::new(spec, members).unwrap();
        let disk = |k: u64| dev.locate(k * 4096).0;
        assert_eq!([disk(0), disk(1)], [0, 1]); // row 0: parity on 2
        assert_eq!([disk(2), disk(3)], [2, 0]); // row 1: parity on 1
        assert_eq!([disk(4), disk(5)], [1, 2]); // row 2: parity on 0
    }

    #[test]
    fn raid5_reads_back_and_rebuilds_a_missing_disk() {
        let data = content(4 * 3 * 16 * 1024);
        for layout in [
            Layout::LeftAsymmetric,
            Layout::RightAsymmetric,
            Layout::LeftSymmetric,
            Layout::RightSymmetric,
        ] {
            let disks = split_raid5(&data, 4, 16 * 1024, layout);
            for missing in [None, Some(0), Some(2)] {
                let spec = RaidSpec {
                    level: Level::Parity(layout),
                    chunk: 16 * 1024,
                    data_offset: 0,
                    member_size: 0,
                    members: vec![Some(String::new()); 4],
                };
                let dev = RaidDevice::new(spec, open_mem(disks.clone(), missing)).unwrap();
                assert_eq!(dev.total_size(), data.len() as u64);
                assert_eq!(
                    dev.read_at(0, data.len()).unwrap(),
                    data,
                    "{layout:?} {missing:?}"
                );
                // A read that crosses chunks and rows.
                assert_eq!(
                    dev.read_at(16_000, 70_000).unwrap(),
                    &data[16_000..86_000],
                    "{layout:?} {missing:?}"
                );
            }
        }
    }

    #[test]
    fn raid0_span_and_mirror() {
        let data = content(6 * 8192);
        let mut a = Vec::new();
        let mut b = Vec::new();
        for (k, c) in data.chunks(8192).enumerate() {
            if k % 2 == 0 { &mut a } else { &mut b }.extend_from_slice(c);
        }
        let spec = RaidSpec::parse("raid0:8k:a,b").unwrap();
        let dev = RaidDevice::new(spec, open_mem(vec![a, b], None)).unwrap();
        assert_eq!(dev.read_at(0, data.len()).unwrap(), data);

        let spec = RaidSpec::parse("span:a,b").unwrap();
        let dev = RaidDevice::new(
            spec,
            open_mem(vec![data[..1000].to_vec(), data[1000..].to_vec()], None),
        )
        .unwrap();
        assert_eq!(dev.read_at(900, 300).unwrap(), &data[900..1200]);

        let spec = RaidSpec::parse("raid1:a,missing").unwrap();
        let dev = RaidDevice::new(spec, open_mem(vec![data.clone(), vec![]], Some(1))).unwrap();
        assert_eq!(dev.read_at(0, 10).unwrap(), &data[..10]);
    }

    #[test]
    fn specs_read_back() {
        for s in [
            "raid5:64k:ls:/dev/sdb,/dev/sdc,missing",
            "raid0:128k:a.img,b.img",
            "raid1:a,b",
            "span:a,b,c",
            "raid5:512k:rs@1m+100m:a,b,c",
            r"raid0:64k:C:\disks\a.img,D:\b.img",
            r"raid0:64k:C:\a%2C b\100%25.img,D:\b.img",
        ] {
            let spec = RaidSpec::parse(s).unwrap();
            assert_eq!(spec.to_spec(), s);
            assert!(is_raid_id(s));
        }
        assert!(RaidSpec::parse("raid5:64k:ls:a,missing,missing").is_err());
        let mut spec = RaidSpec::parse("span:a,b").unwrap();
        spec.members[0] = Some("x, y %2C 5%25.img".to_string());
        assert_eq!(RaidSpec::parse(&spec.to_spec()).unwrap(), spec);
        assert!(RaidSpec::parse("raid6:64k:a,b,c,d").is_err());
        assert!(RaidSpec::parse("raid0:3k:a,b").is_err());
        assert_eq!(
            RaidSpec::parse(r"raid0:64k:C:\disks\a.img,D:\b.img")
                .unwrap()
                .members[0]
                .as_deref(),
            Some(r"C:\disks\a.img")
        );
    }

    /// An md 1.2 member superblock, laid out as mdadm writes it.
    pub(crate) fn md_superblock(
        level: i32,
        layout: u32,
        chunk_sectors: u32,
        disks: u32,
        role: u16,
        size_sectors: u64,
    ) -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        b[0..4].copy_from_slice(&MD_MAGIC.to_le_bytes());
        b[4..8].copy_from_slice(&1u32.to_le_bytes());
        b[16..32].copy_from_slice(&[7u8; 16]);
        b[32..36].copy_from_slice(b"nas0");
        b[72..76].copy_from_slice(&level.to_le_bytes());
        b[76..80].copy_from_slice(&layout.to_le_bytes());
        b[80..88].copy_from_slice(&size_sectors.to_le_bytes());
        b[88..92].copy_from_slice(&chunk_sectors.to_le_bytes());
        b[92..96].copy_from_slice(&disks.to_le_bytes());
        b[128..136].copy_from_slice(&2048u64.to_le_bytes()); // data at 1 MB
        b[160..164].copy_from_slice(&u32::from(role).to_le_bytes());
        b[200..208].copy_from_slice(&5u64.to_le_bytes());
        b[220..224].copy_from_slice(&disks.to_le_bytes());
        for d in 0..disks as usize {
            b[256 + d * 2..258 + d * 2].copy_from_slice(&(d as u16).to_le_bytes());
        }
        b
    }

    #[test]
    fn md_superblocks_give_the_array_in_order() {
        let data = content(2 * 3 * 64 * 1024);
        let disks = split_raid5(&data, 3, 64 * 1024, Layout::LeftSymmetric);
        let mut imgs: Vec<Vec<u8>> = Vec::new();
        for (role, d) in disks.iter().enumerate() {
            let mut img = vec![0u8; 1 << 20];
            img[4096..8192].copy_from_slice(&md_superblock(
                5,
                2,
                128,
                3,
                role as u16,
                (d.len() / 512) as u64,
            ));
            img.extend_from_slice(d);
            imgs.push(img);
        }
        // Given out of order, and with disk 1 left out.
        let devs: Vec<(String, Arc<dyn BlockDevice>)> = vec![
            ("c".into(), Arc::new(MemDev(imgs[2].clone()))),
            ("a".into(), Arc::new(MemDev(imgs[0].clone()))),
        ];
        let open = |p: &str| -> io::Result<Arc<dyn BlockDevice>> {
            Ok(Arc::clone(&devs.iter().find(|(n, _)| n == p).unwrap().1))
        };
        let spec = detect_md(&["c".into(), "a".into()], &open).unwrap();
        assert_eq!(spec.level, Level::Parity(Layout::LeftSymmetric));
        assert_eq!(spec.chunk, 64 * 1024);
        assert_eq!(spec.data_offset, 1 << 20);
        assert_eq!(spec.members, [Some("a".into()), None, Some("c".into())]);
        let dev = super::open(&spec.to_spec(), &open).unwrap();
        assert_eq!(dev.read_at(0, data.len()).unwrap(), data);
    }
}
