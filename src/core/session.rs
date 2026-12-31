//! Saves and loads scan results (`.orscan`) so a long scan does not have to be
//! repeated after the app is closed.
//!
//! Small versioned binary format, little-endian, no extra dependencies:
//! `ORSCAN\0\0`, u32 version, source device, elapsed seconds, warnings, entries.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use crate::core::types::{
    BusKind, DeviceInfo, EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind,
    RecoveredEntry,
};

const MAGIC: &[u8; 8] = b"ORSCAN\0\0";
const VERSION: u32 = 1;

/// Everything needed to show a scan again and recover from it.
#[derive(Debug, Clone)]
pub struct ScanSession {
    pub device: DeviceInfo,
    pub elapsed_secs: f64,
    pub warnings: Vec<String>,
    pub entries: Vec<RecoveredEntry>,
}

pub(crate) fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

pub(crate) struct Enc<W: Write>(pub(crate) W);

impl<W: Write> Enc<W> {
    pub(crate) fn u8(&mut self, v: u8) -> io::Result<()> {
        self.0.write_all(&[v])
    }
    pub(crate) fn u32(&mut self, v: u32) -> io::Result<()> {
        self.0.write_all(&v.to_le_bytes())
    }
    pub(crate) fn u64(&mut self, v: u64) -> io::Result<()> {
        self.0.write_all(&v.to_le_bytes())
    }
    pub(crate) fn bool(&mut self, v: bool) -> io::Result<()> {
        self.u8(u8::from(v))
    }
    pub(crate) fn bytes(&mut self, v: &[u8]) -> io::Result<()> {
        self.u64(v.len() as u64)?;
        self.0.write_all(v)
    }
    pub(crate) fn str(&mut self, v: &str) -> io::Result<()> {
        self.bytes(v.as_bytes())
    }
    pub(crate) fn opt_u64(&mut self, v: Option<u64>) -> io::Result<()> {
        match v {
            Some(x) => {
                self.u8(1)?;
                self.u64(x)
            }
            None => self.u8(0),
        }
    }
}

pub(crate) struct Dec<R: Read>(pub(crate) R);

impl<R: Read> Dec<R> {
    pub(crate) fn u8(&mut self) -> io::Result<u8> {
        let mut b = [0u8; 1];
        self.0.read_exact(&mut b)?;
        Ok(b[0])
    }
    pub(crate) fn u32(&mut self) -> io::Result<u32> {
        let mut b = [0u8; 4];
        self.0.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    pub(crate) fn u64(&mut self) -> io::Result<u64> {
        let mut b = [0u8; 8];
        self.0.read_exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    pub(crate) fn bool(&mut self) -> io::Result<bool> {
        Ok(self.u8()? != 0)
    }
    pub(crate) fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let len = self.u64()?;
        if len > 1 << 30 {
            return Err(bad("field too large"));
        }
        let mut v = vec![0u8; len as usize];
        self.0.read_exact(&mut v)?;
        Ok(v)
    }
    pub(crate) fn str(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| bad("invalid text"))
    }
    pub(crate) fn opt_u64(&mut self) -> io::Result<Option<u64>> {
        Ok(if self.u8()? == 1 {
            Some(self.u64()?)
        } else {
            None
        })
    }
}

// Enums are stored as fixed codes so reordering variants never breaks old files.

fn fs_code(v: FileSystemKind) -> u8 {
    match v {
        FileSystemKind::Ntfs => 0,
        FileSystemKind::ExFat => 1,
        FileSystemKind::Fat32 => 2,
        FileSystemKind::RawCarved => 3,
        FileSystemKind::Unknown => 4,
        FileSystemKind::Ext4 => 5,
        FileSystemKind::HfsPlus => 6,
        FileSystemKind::Apfs => 7,
        FileSystemKind::ReFs => 8,
    }
}
fn fs_from(c: u8) -> io::Result<FileSystemKind> {
    Ok(match c {
        0 => FileSystemKind::Ntfs,
        1 => FileSystemKind::ExFat,
        2 => FileSystemKind::Fat32,
        3 => FileSystemKind::RawCarved,
        4 => FileSystemKind::Unknown,
        5 => FileSystemKind::Ext4,
        6 => FileSystemKind::HfsPlus,
        7 => FileSystemKind::Apfs,
        8 => FileSystemKind::ReFs,
        _ => return Err(bad("unknown file system code")),
    })
}
fn bus_code(v: BusKind) -> u8 {
    match v {
        BusKind::Nvme => 0,
        BusKind::Sata => 1,
        BusKind::Usb => 2,
        BusKind::SdMmc => 3,
        BusKind::Virtual => 4,
        BusKind::ImageFile => 5,
        BusKind::Other => 6,
    }
}
fn bus_from(c: u8) -> io::Result<BusKind> {
    Ok(match c {
        0 => BusKind::Nvme,
        1 => BusKind::Sata,
        2 => BusKind::Usb,
        3 => BusKind::SdMmc,
        4 => BusKind::Virtual,
        5 => BusKind::ImageFile,
        6 => BusKind::Other,
        _ => return Err(bad("unknown bus code")),
    })
}
fn health_code(v: FileHealth) -> u8 {
    match v {
        FileHealth::Intact => 0,
        FileHealth::Resident => 1,
        FileHealth::ZeroByte => 2,
        FileHealth::LikelyTrimmedZero => 3,
        FileHealth::PartialOrCorrupted => 4,
        FileHealth::Overwritten => 5,
        FileHealth::Existing => 6,
        FileHealth::NameOnly => 7,
    }
}
fn health_from(c: u8) -> io::Result<FileHealth> {
    Ok(match c {
        0 => FileHealth::Intact,
        1 => FileHealth::Resident,
        2 => FileHealth::ZeroByte,
        3 => FileHealth::LikelyTrimmedZero,
        4 => FileHealth::PartialOrCorrupted,
        5 => FileHealth::Overwritten,
        6 => FileHealth::Existing,
        7 => FileHealth::NameOnly,
        _ => return Err(bad("unknown health code")),
    })
}
pub(crate) fn category_code(v: FileCategory) -> u8 {
    match v {
        FileCategory::All => 0,
        FileCategory::Images => 1,
        FileCategory::Documents => 2,
        FileCategory::VideosAudio => 3,
        FileCategory::Archives => 4,
        FileCategory::CodeConfig => 5,
        FileCategory::Other => 6,
    }
}
pub(crate) fn category_from(c: u8) -> io::Result<FileCategory> {
    Ok(match c {
        0 => FileCategory::All,
        1 => FileCategory::Images,
        2 => FileCategory::Documents,
        3 => FileCategory::VideosAudio,
        4 => FileCategory::Archives,
        5 => FileCategory::CodeConfig,
        6 => FileCategory::Other,
        _ => return Err(bad("unknown category code")),
    })
}

fn write_device<W: Write>(e: &mut Enc<W>, d: &DeviceInfo) -> io::Result<()> {
    e.str(&d.id)?;
    e.str(&d.display_name)?;
    match &d.mount_point {
        Some(m) => {
            e.u8(1)?;
            e.str(m)?;
        }
        None => e.u8(0)?,
    }
    e.str(&d.volume_label)?;
    e.u8(fs_code(d.fs_kind))?;
    e.u8(bus_code(d.bus_kind))?;
    e.bool(d.is_removable)?;
    e.bool(d.is_physical_partition)?;
    e.u64(d.total_bytes)?;
    e.u64(d.free_bytes)?;
    e.u32(d.sector_size)?;
    e.u64(d.base_offset)?;
    e.u64(d.part_length)?;
    e.str(&d.raw_device_path)?;
    e.opt_u64(d.physical_disk_number.map(u64::from))
}

fn read_device<R: Read>(d: &mut Dec<R>) -> io::Result<DeviceInfo> {
    Ok(DeviceInfo {
        id: d.str()?,
        display_name: d.str()?,
        mount_point: if d.u8()? == 1 { Some(d.str()?) } else { None },
        volume_label: d.str()?,
        fs_kind: fs_from(d.u8()?)?,
        bus_kind: bus_from(d.u8()?)?,
        is_removable: d.bool()?,
        is_physical_partition: d.bool()?,
        total_bytes: d.u64()?,
        free_bytes: d.u64()?,
        sector_size: d.u32()?,
        base_offset: d.u64()?,
        part_length: d.u64()?,
        raw_device_path: d.str()?,
        physical_disk_number: d.opt_u64()?.map(|n| n as u32),
    })
}

fn write_entry<W: Write>(e: &mut Enc<W>, x: &RecoveredEntry) -> io::Result<()> {
    e.u64(x.id)?;
    // Name and folder are part of `rel_path` now; still written so scan files
    // stay readable by older versions.
    e.str(x.name())?;
    e.str(&x.rel_path)?;
    e.str(x.folder_path())?;
    e.str(&x.ext)?;
    e.u64(x.size)?;
    e.u64(x.modified_unix as u64)?;
    e.u8(fs_code(x.fs_kind))?;
    e.u8(health_code(x.health))?;
    e.u8(category_code(x.category))?;
    e.str(&x.source.to_string())?;
    match &x.payload {
        FilePayload::Empty => e.u8(0),
        FilePayload::Inline(data) => {
            e.u8(1)?;
            e.bytes(data)
        }
        FilePayload::Extents {
            runs,
            unit_bytes,
            file_size,
            compressed,
            compression_unit_bytes,
        } => {
            e.u8(2)?;
            e.u64(runs.len() as u64)?;
            for (off, len) in runs {
                e.opt_u64(*off)?;
                e.u64(*len)?;
            }
            e.u64(*unit_bytes)?;
            e.u64(*file_size)?;
            e.bool(*compressed)?;
            e.u64(*compression_unit_bytes)
        }
    }
}

fn read_entry<R: Read>(d: &mut Dec<R>) -> io::Result<RecoveredEntry> {
    let id = d.u64()?;
    let _name = d.str()?;
    let rel_path = d.str()?;
    let _folder_path = d.str()?;
    let ext = d.str()?;
    let size = d.u64()?;
    let modified_unix = d.u64()? as i64;
    let fs_kind = fs_from(d.u8()?)?;
    let health = health_from(d.u8()?)?;
    let category = category_from(d.u8()?)?;
    let source = EntrySource::parse(&d.str()?);
    let payload = match d.u8()? {
        0 => FilePayload::Empty,
        1 => FilePayload::Inline(d.bytes()?),
        2 => {
            let n = d.u64()?;
            if n > 50_000_000 {
                return Err(bad("too many runs"));
            }
            let mut runs = Vec::with_capacity(n.min(1 << 16) as usize);
            for _ in 0..n {
                runs.push((d.opt_u64()?, d.u64()?));
            }
            FilePayload::Extents {
                runs,
                unit_bytes: d.u64()?,
                file_size: d.u64()?,
                compressed: d.bool()?,
                compression_unit_bytes: d.u64()?,
            }
        }
        _ => return Err(bad("unknown payload kind")),
    };
    Ok(RecoveredEntry {
        id,
        rel_path,
        ext,
        size,
        modified_unix,
        fs_kind,
        health,
        category,
        source,
        payload,
    })
}

/// Writes a scan file. Takes the parts by reference so a large result list is
/// not copied just to be saved.
pub fn save_session(
    path: &Path,
    device: &DeviceInfo,
    elapsed_secs: f64,
    warnings: &[String],
    entries: &[RecoveredEntry],
) -> io::Result<()> {
    let mut e = Enc(BufWriter::new(File::create(path)?));
    e.0.write_all(MAGIC)?;
    e.u32(VERSION)?;
    write_device(&mut e, device)?;
    e.u64(elapsed_secs.to_bits())?;
    e.u64(warnings.len() as u64)?;
    for w in warnings {
        e.str(w)?;
    }
    e.u64(entries.len() as u64)?;
    for x in entries {
        write_entry(&mut e, x)?;
    }
    e.0.flush()
}

pub fn load_session(path: &Path) -> io::Result<ScanSession> {
    let mut d = Dec(BufReader::new(File::open(path)?));
    let mut magic = [0u8; 8];
    d.0.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(bad("not an OpenRecover scan file"));
    }
    let version = d.u32()?;
    if version != VERSION {
        return Err(bad(&format!("unsupported scan file version {}", version)));
    }
    let device = read_device(&mut d)?;
    let elapsed_secs = f64::from_bits(d.u64()?);
    let n_warn = d.u64()?.min(10_000);
    let warnings = (0..n_warn)
        .map(|_| d.str())
        .collect::<io::Result<Vec<_>>>()?;
    let n = d.u64()?;
    if n > 100_000_000 {
        return Err(bad("too many entries"));
    }
    let mut entries = Vec::with_capacity(n.min(10_000_000) as usize);
    for _ in 0..n {
        entries.push(read_entry(&mut d)?);
    }
    Ok(ScanSession {
        device,
        elapsed_secs,
        warnings,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> DeviceInfo {
        DeviceInfo {
            id: "phys:1".into(),
            display_name: "Disk 1 - Test".into(),
            mount_point: Some("E:\\".into()),
            volume_label: "USB".into(),
            fs_kind: FileSystemKind::ExFat,
            bus_kind: BusKind::Usb,
            is_removable: true,
            is_physical_partition: false,
            total_bytes: 64_000_000_000,
            free_bytes: 1,
            sector_size: 4096,
            base_offset: 1_048_576,
            part_length: 63_000_000_000,
            raw_device_path: "\\\\.\\E:".into(),
            physical_disk_number: Some(1),
        }
    }

    fn entry(i: u64, payload: FilePayload, health: FileHealth) -> RecoveredEntry {
        RecoveredEntry {
            id: i,
            rel_path: format!("Resimler/Tatil Fotoğrafı {}.jpg", i),
            ext: "jpg".into(),
            size: 1234 + i,
            modified_unix: 1_600_000_000 + i as i64,
            fs_kind: FileSystemKind::Ntfs,
            health,
            category: FileCategory::Images,
            source: [
                EntrySource::Mft(i),
                EntrySource::Carved(0xABC0 + i),
                EntrySource::Fat32(i as u32),
                EntrySource::ExFat(i as u32),
                EntrySource::Ext4Journal(i as u32),
            ][i as usize % 5],
            payload,
        }
    }

    #[test]
    fn session_round_trips_every_field() {
        let session = ScanSession {
            device: device(),
            elapsed_secs: 12.75,
            warnings: vec!["Carved duplicates hidden: 3 (already found by name)".into()],
            entries: vec![
                entry(1, FilePayload::Empty, FileHealth::ZeroByte),
                entry(2, FilePayload::Inline(vec![1, 2, 3]), FileHealth::Resident),
                entry(
                    3,
                    FilePayload::Extents {
                        runs: vec![(Some(10), 2), (None, 3), (Some(99), 1)],
                        unit_bytes: 4096,
                        file_size: 20_000,
                        compressed: true,
                        compression_unit_bytes: 65_536,
                    },
                    FileHealth::Overwritten,
                ),
            ],
        };
        let path =
            std::env::temp_dir().join(format!("openrecover_session_{}.orscan", std::process::id()));
        save_session(
            &path,
            &session.device,
            session.elapsed_secs,
            &session.warnings,
            &session.entries,
        )
        .unwrap();
        let loaded = load_session(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(format!("{:?}", loaded), format!("{:?}", session));
    }

    #[test]
    fn index_sources_survive_a_session_round_trip() {
        let mut a = entry(1, FilePayload::Empty, FileHealth::NameOnly);
        a.source = EntrySource::Index(0);
        let mut b = entry(2, FilePayload::Empty, FileHealth::NameOnly);
        b.source = EntrySource::Index(77);
        let path = std::env::temp_dir().join(format!(
            "openrecover_session_index_{}.orscan",
            std::process::id()
        ));
        save_session(&path, &device(), 1.0, &[], &[a, b]).unwrap();
        let loaded = load_session(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.entries[0].source, EntrySource::Index(0));
        assert_eq!(loaded.entries[1].source, EntrySource::Index(77));
        // Files saved before "Index" existed wrote the record number even when zero.
        assert_eq!(EntrySource::parse("Index -> MFT #0"), EntrySource::Index(0));
    }

    #[test]
    fn foreign_files_are_rejected() {
        let path =
            std::env::temp_dir().join(format!("openrecover_notsession_{}.bin", std::process::id()));
        std::fs::write(&path, b"PK\x03\x04 definitely a zip").unwrap();
        assert_eq!(
            load_session(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::remove_file(&path).unwrap();
    }
}
