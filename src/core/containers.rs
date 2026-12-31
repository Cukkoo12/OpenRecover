//! Disk images that are not a plain copy of the disk: VHD, VHDX (virtual
//! machines, Windows backups) and E01 (forensic tools). Each is opened as the
//! disk it holds. Read only.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::core::device::{BlockDevice, ImageFileDevice};

const EWF_SIGNATURE: &[u8] = b"EVF\x09\x0D\x0A\xFF\x00";

fn bad(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// Exactly `len` bytes at `off`.
fn exact(dev: &dyn BlockDevice, off: u64, len: usize) -> io::Result<Vec<u8>> {
    let data = dev.read_at(off, len)?;
    if data.len() == len {
        Ok(data)
    } else {
        Err(bad("the image file ends early"))
    }
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap_or_default())
}

fn be64(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes(b[o..o + 8].try_into().unwrap_or_default())
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap_or_default())
}

fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or_default())
}

/// Opens the image at `path` as the disk inside it: VHDX, E01 and VHD are
/// told by their content; anything else is a raw copy.
pub fn open_image(path: &Path) -> io::Result<Arc<dyn BlockDevice>> {
    let file = ImageFileDevice::open(path)?;
    let head = file.read_at(0, 8)?;
    if head == b"vhdxfile" {
        return Ok(Arc::new(Mapped::vhdx(file)?));
    }
    if head == EWF_SIGNATURE {
        return Ok(Arc::new(Ewf::open(path)?));
    }
    if head.starts_with(b"EVF2") || head.starts_with(b"LVF") {
        return Err(bad(
            "this kind of EnCase image (Ex01 / L01) is not supported",
        ));
    }
    let size = file.total_size();
    let footer = file.read_at(size.saturating_sub(512), 512)?;
    let footer = if vhd_footer(&footer) {
        Some(footer)
    } else if head == b"conectix" {
        // A dynamic disk keeps a copy at the front, for a damaged end.
        Some(file.read_at(0, 512)?).filter(|f| vhd_footer(f))
    } else {
        None
    };
    match footer {
        Some(f) => Ok(Arc::new(Mapped::vhd(file, &f)?)),
        None => Ok(Arc::new(file)),
    }
}

/// Whether `f` is a VHD footer: its cookie and its checksum.
fn vhd_footer(f: &[u8]) -> bool {
    f.len() == 512 && f.starts_with(b"conectix") && {
        let sum: u32 = f
            .iter()
            .enumerate()
            .filter(|&(i, _)| !(64..68).contains(&i))
            .map(|(_, &b)| u32::from(b))
            .sum();
        !sum == be32(f, 64)
    }
}

/// A virtual disk kept as blocks placed anywhere in one file (or not at all:
/// those read as zeros).
struct Mapped {
    file: ImageFileDevice,
    size: u64,
    block: u64,
    /// File offset of each block's data.
    blocks: Vec<Option<u64>>,
    sector: u32,
}

impl Mapped {
    fn vhd(file: ImageFileDevice, footer: &[u8]) -> io::Result<Self> {
        let size = be64(footer, 48);
        match be32(footer, 60) {
            // Fixed: the disk, then the footer.
            2 => Ok(Self {
                size: size.min(file.total_size().saturating_sub(512)),
                block: size.max(1),
                blocks: vec![Some(0)],
                sector: 512,
                file,
            }),
            3 => {
                let header = exact(&file, be64(footer, 16), 1024)?;
                if !header.starts_with(b"cxsparse") {
                    return Err(bad("damaged VHD header"));
                }
                let entries = be32(&header, 28) as usize;
                let block = u64::from(be32(&header, 32));
                if !block.is_power_of_two() || block < 512 || entries > 1 << 22 {
                    return Err(bad("damaged VHD header"));
                }
                let table = exact(&file, be64(&header, 16), entries * 4)?;
                // Each block is preceded by one bit per sector, in whole sectors.
                let bitmap = (block / 512).div_ceil(8 * 512) * 512;
                let blocks = table
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|e| {
                        let at = u32::from_be_bytes(*e);
                        (at != u32::MAX).then(|| u64::from(at) * 512 + bitmap)
                    })
                    .collect();
                Ok(Self {
                    size,
                    block,
                    blocks,
                    sector: 512,
                    file,
                })
            }
            4 => Err(bad(
                "this VHD only holds changes against another disk (differencing)",
            )),
            _ => Err(bad("unknown kind of VHD")),
        }
    }

    fn vhdx(file: ImageFileDevice) -> io::Result<Self> {
        const BAT: [u8; 16] = [
            0x66, 0x77, 0xC2, 0x2D, 0x23, 0xF6, 0x00, 0x42, 0x9D, 0x64, 0x11, 0x5E, 0x9B, 0xFD,
            0x4A, 0x08,
        ];
        const METADATA: [u8; 16] = [
            0x06, 0xA2, 0x7C, 0x8B, 0x90, 0x47, 0x9A, 0x4B, 0xB8, 0xFE, 0x57, 0x5F, 0x05, 0x0F,
            0x88, 0x6E,
        ];
        const PARAMETERS: [u8; 16] = [
            0x37, 0x67, 0xA1, 0xCA, 0x36, 0xFA, 0x43, 0x4D, 0xB3, 0xB6, 0x33, 0xF0, 0xAA, 0x44,
            0xE7, 0x6B,
        ];
        const DISK_SIZE: [u8; 16] = [
            0x24, 0x42, 0xA5, 0x2F, 0x1B, 0xCD, 0x76, 0x48, 0xB2, 0x11, 0x5D, 0xBE, 0xD8, 0x3B,
            0xF4, 0xB8,
        ];
        const SECTOR_SIZE: [u8; 16] = [
            0x1D, 0xBF, 0x41, 0x81, 0x6F, 0xA9, 0x09, 0x47, 0xBA, 0x47, 0xF2, 0x33, 0xA8, 0xFA,
            0xAB, 0x5F,
        ];
        // The region table is stored twice.
        let regions = [3u64 << 16, 4 << 16]
            .iter()
            .filter_map(|&at| exact(&file, at, 64 << 10).ok())
            .find(|t| t.starts_with(b"regi"))
            .ok_or_else(|| bad("damaged VHDX: no region table"))?;
        let region = |guid: [u8; 16]| {
            (0..le32(&regions, 8).min(2047) as usize)
                .map(|i| &regions[16 + i * 32..48 + i * 32])
                .find(|e| e[..16] == guid)
                .map(|e| (le64(e, 16), le32(e, 24) as usize))
                .ok_or_else(|| bad("damaged VHDX: a region is missing"))
        };
        let (meta_at, _) = region(METADATA)?;
        let table = exact(&file, meta_at, 64 << 10)?;
        if !table.starts_with(b"metadata") {
            return Err(bad("damaged VHDX: no metadata"));
        }
        let count = u16::from_le_bytes([table[10], table[11]]).min(2047);
        let item = |guid: [u8; 16], len: usize| -> io::Result<Vec<u8>> {
            let at = (0..usize::from(count))
                .map(|i| &table[32 + i * 32..64 + i * 32])
                .find(|e| e[..16] == guid)
                .map(|e| u64::from(le32(e, 16)))
                .ok_or_else(|| bad("damaged VHDX: metadata is missing"))?;
            exact(&file, meta_at + at, len)
        };
        let parameters = item(PARAMETERS, 8)?;
        let block = u64::from(le32(&parameters, 0));
        if le32(&parameters, 4) & 2 != 0 {
            return Err(bad(
                "this VHDX only holds changes against another disk (differencing)",
            ));
        }
        let size = le64(&item(DISK_SIZE, 8)?, 0);
        let sector = le32(&item(SECTOR_SIZE, 4)?, 0);
        if !block.is_power_of_two()
            || block < 1 << 20
            || !matches!(sector, 512 | 4096)
            || size / block >= 1 << 26
        {
            return Err(bad("damaged VHDX: impossible sizes"));
        }
        // After every `ratio` data blocks the table has one bitmap entry.
        let ratio = (u64::from(sector) << 23) / block;
        let count = size.div_ceil(block);
        let entries = count + count.saturating_sub(1) / ratio.max(1);
        let (bat_at, bat_len) = region(BAT)?;
        let bat = exact(&file, bat_at, (entries as usize * 8).min(bat_len))?;
        let blocks = (0..count)
            .map(|i| {
                let at = (i + i / ratio.max(1)) as usize * 8;
                let entry = bat.get(at..at + 8).map_or(0, |e| le64(e, 0));
                // State 6: the block is fully there; the offset is in MB.
                (entry & 7 == 6).then_some((entry >> 20) << 20)
            })
            .collect();
        Ok(Self {
            size,
            block,
            blocks,
            sector,
            file,
        })
    }
}

impl BlockDevice for Mapped {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = self.size.min(offset.saturating_add(len as u64));
        let mut out = Vec::with_capacity(end.saturating_sub(offset) as usize);
        let mut at = offset;
        while at < end {
            let inside = at % self.block;
            let n = (self.block - inside).min(end - at) as usize;
            match self
                .blocks
                .get((at / self.block) as usize)
                .copied()
                .flatten()
            {
                Some(data) => out.extend(exact(&self.file, data + inside, n)?),
                None => out.resize(out.len() + n, 0),
            }
            at += n as u64;
        }
        Ok(out)
    }

    fn total_size(&self) -> u64 {
        self.size
    }

    fn sector_size(&self) -> u32 {
        self.sector
    }

    fn parallel_readers(&self) -> usize {
        self.file.parallel_readers()
    }
}

/// Where one chunk of an E01 is stored.
struct Chunk {
    segment: usize,
    at: u64,
    len: u64,
    compressed: bool,
}

/// Expert Witness (EnCase) image: the disk cut into chunks, mostly zlib
/// compressed, spread over `.E01`, `.E02`, ... files.
struct Ewf {
    segments: Vec<ImageFileDevice>,
    chunks: Vec<Chunk>,
    chunk_size: u64,
    size: u64,
    sector: u32,
    /// The last chunk unpacked: small reads tend to stay in one.
    last: Mutex<(usize, Arc<Vec<u8>>)>,
}

/// Name of segment `n` (from 1): E01..E99, then EAA..EZZ.
fn segment_path(first: &Path, n: usize) -> PathBuf {
    let lower = first
        .extension()
        .is_some_and(|e| e.to_string_lossy().starts_with('e'));
    let ext = if n < 100 {
        format!("E{n:02}")
    } else {
        let k = n - 100;
        let letter = |v: usize| char::from(b'A' + (v % 26) as u8);
        format!(
            "{}{}{}",
            char::from(b'E' + (k / 676) as u8),
            letter(k / 26),
            letter(k)
        )
    };
    first.with_extension(if lower { ext.to_lowercase() } else { ext })
}

impl Ewf {
    fn open(path: &Path) -> io::Result<Self> {
        let mut segments = vec![ImageFileDevice::open(path)?];
        let mut chunks = Vec::new();
        let (mut chunk_size, mut size, mut sector) = (0u64, 0u64, 0u32);
        loop {
            let segment = segments.len() - 1;
            let file = &segments[segment];
            let mut at = 13u64;
            // Where the chunk data of the current `sectors` section ends.
            let mut data_end = 0u64;
            let mut finished = false;
            for _ in 0..100_000 {
                let head = exact(file, at, 76)?;
                let kind = head[..16].split(|&b| b == 0).next().unwrap_or_default();
                let next = le64(&head, 16);
                let body = at + 76;
                match kind {
                    b"volume" | b"disk" if chunk_size == 0 => {
                        let v = exact(file, body, 24)?;
                        sector = le32(&v, 12);
                        chunk_size = u64::from(le32(&v, 8)) * u64::from(sector);
                        size = le64(&v, 16).saturating_mul(u64::from(sector));
                        if !matches!(sector, 512 | 4096) || !(1..=1 << 26).contains(&chunk_size) {
                            return Err(bad("damaged E01: impossible sizes"));
                        }
                    }
                    b"sectors" => data_end = at + le64(&head, 24),
                    b"table" => {
                        let v = exact(file, body, 24)?;
                        let count = le32(&v, 0) as usize;
                        let base = le64(&v, 8);
                        if count > 1 << 20 {
                            return Err(bad("damaged E01: impossible chunk table"));
                        }
                        let table = exact(file, body + 24, count * 4)?;
                        let entries: Vec<u32> = table
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|e| u32::from_le_bytes(*e))
                            .collect();
                        for (i, &e) in entries.iter().enumerate() {
                            let start = base + u64::from(e & 0x7FFF_FFFF);
                            let end = match entries.get(i + 1) {
                                Some(&n) => base + u64::from(n & 0x7FFF_FFFF),
                                // Older files keep the data inside the table.
                                None if data_end > start => data_end,
                                None => at + le64(&head, 24),
                            };
                            chunks.push(Chunk {
                                segment,
                                at: start,
                                len: end.saturating_sub(start),
                                compressed: e >> 31 == 1,
                            });
                        }
                    }
                    b"done" => finished = true,
                    _ => {}
                }
                if finished || kind == b"next" || next <= at {
                    break;
                }
                at = next;
            }
            if finished {
                break;
            }
            let more = segment_path(path, segments.len() + 1);
            if !more.exists() {
                return Err(bad(format!(
                    "a part of the image is missing: {}",
                    more.display()
                )));
            }
            segments.push(ImageFileDevice::open(&more)?);
        }
        if chunk_size == 0 || chunks.len() as u64 != size.div_ceil(chunk_size) {
            return Err(bad("damaged or incomplete E01: chunks are missing"));
        }
        Ok(Self {
            segments,
            chunks,
            chunk_size,
            size,
            sector,
            last: Mutex::new((usize::MAX, Arc::default())),
        })
    }

    fn chunk(&self, i: usize) -> io::Result<Arc<Vec<u8>>> {
        {
            let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if last.0 == i {
                return Ok(Arc::clone(&last.1));
            }
        }
        let c = self.chunks.get(i).ok_or_else(|| bad("no such chunk"))?;
        // Stored chunks carry a 4-byte checksum after the data.
        if c.len > self.chunk_size + self.chunk_size / 8 + 64 {
            return Err(bad("damaged E01: a chunk is too long"));
        }
        let raw = exact(&self.segments[c.segment], c.at, c.len as usize)?;
        let want = self.chunk_size.min(self.size - i as u64 * self.chunk_size) as usize;
        let mut data = Vec::with_capacity(want);
        if c.compressed {
            flate2::read::ZlibDecoder::new(&raw[..])
                .take(want as u64)
                .read_to_end(&mut data)?;
        } else {
            data.extend_from_slice(raw.get(..want).unwrap_or(&raw));
        }
        if data.len() != want {
            return Err(bad("damaged E01: a chunk is too short"));
        }
        let data = Arc::new(data);
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = (i, Arc::clone(&data));
        Ok(data)
    }
}

impl BlockDevice for Ewf {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = self.size.min(offset.saturating_add(len as u64));
        let mut out = Vec::with_capacity(end.saturating_sub(offset) as usize);
        let mut at = offset;
        while at < end {
            let chunk = self.chunk((at / self.chunk_size) as usize)?;
            let inside = (at % self.chunk_size) as usize;
            let n = (chunk.len() - inside).min((end - at) as usize);
            out.extend_from_slice(&chunk[inside..inside + n]);
            at += n as u64;
        }
        Ok(out)
    }

    fn total_size(&self) -> u64 {
        self.size
    }

    fn sector_size(&self) -> u32 {
        self.sector
    }

    fn parallel_readers(&self) -> usize {
        self.segments[0].parallel_readers()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp(name: &str, data: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "openrecover_container_{}_{name}",
            std::process::id()
        ));
        std::fs::write(&path, data).unwrap();
        path
    }

    fn put(f: &mut [u8], at: usize, data: &[u8]) {
        f[at..at + data.len()].copy_from_slice(data);
    }

    /// The disk every test image holds: each sector filled with its number.
    fn disk(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i / 512 % 251) as u8).collect()
    }

    fn read_all(path: &Path) -> Vec<u8> {
        let dev = open_image(path).unwrap();
        // Odd offsets and sizes across block borders.
        let mut out = Vec::new();
        let mut at = 0;
        while at < dev.total_size() {
            let part = dev.read_at(at, 100_003).unwrap();
            assert!(!part.is_empty());
            at += part.len() as u64;
            out.extend(part);
        }
        out
    }

    fn footer(size: u64, kind: u32, header_at: u64) -> Vec<u8> {
        let mut f = vec![0u8; 512];
        put(&mut f, 0, b"conectix");
        put(&mut f, 16, &header_at.to_be_bytes());
        put(&mut f, 48, &size.to_be_bytes());
        put(&mut f, 60, &kind.to_be_bytes());
        let sum: u32 = f.iter().map(|&b| u32::from(b)).sum();
        put(&mut f, 64, &(!sum).to_be_bytes());
        f
    }

    #[test]
    fn fixed_and_dynamic_vhds_read_as_their_disks() {
        let data = disk(256 * 1024);
        let mut fixed = data.clone();
        fixed.extend(footer(data.len() as u64, 2, u64::MAX));
        let path = temp("fixed.vhd", &fixed);
        assert_eq!(read_all(&path), data);
        let _ = std::fs::remove_file(path);

        // Two blocks of which the first was never written. In the smallest
        // ones, the bitmap before the data is less than a byte.
        for block in [512, 2048, 64 * 1024] {
            let mut f = footer(2 * block as u64, 3, 512);
            let mut header = vec![0u8; 1024];
            put(&mut header, 0, b"cxsparse");
            put(&mut header, 16, &1536u64.to_be_bytes());
            put(&mut header, 28, &2u32.to_be_bytes());
            put(&mut header, 32, &(block as u32).to_be_bytes());
            f.extend(header);
            let mut bat = vec![0xFFu8; 512];
            put(&mut bat, 4, &4u32.to_be_bytes()); // block 1 at sector 4
            f.extend(bat);
            assert_eq!(f.len(), 2048);
            f.extend(vec![0xFF; 512]); // sector bitmap
            f.extend(&data[..block]);
            f.extend(footer(2 * block as u64, 3, 512));
            let path = temp("dynamic.vhd", &f);
            let mut expected = vec![0u8; block];
            expected.extend(&data[..block]);
            assert_eq!(read_all(&path), expected);
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_vhdx_reads_as_its_disk() {
        let mb = 1usize << 20;
        let mut f = vec![0u8; 5 * mb];
        put(&mut f, 0, b"vhdxfile");
        let regions = 3 << 16;
        put(&mut f, regions, b"regi");
        put(&mut f, regions + 8, &2u32.to_le_bytes());
        let bat_guid = [
            0x66, 0x77, 0xC2, 0x2D, 0x23, 0xF6, 0x00, 0x42, 0x9D, 0x64, 0x11, 0x5E, 0x9B, 0xFD,
            0x4A, 0x08u8,
        ];
        let meta_guid = [
            0x06, 0xA2, 0x7C, 0x8B, 0x90, 0x47, 0x9A, 0x4B, 0xB8, 0xFE, 0x57, 0x5F, 0x05, 0x0F,
            0x88, 0x6Eu8,
        ];
        for (i, (guid, at)) in [(bat_guid, mb as u64), (meta_guid, 2 * mb as u64)]
            .iter()
            .enumerate()
        {
            let e = regions + 16 + i * 32;
            put(&mut f, e, guid);
            put(&mut f, e + 16, &at.to_le_bytes());
            put(&mut f, e + 24, &(mb as u32).to_le_bytes());
        }
        let meta = 2 * mb;
        put(&mut f, meta, b"metadata");
        put(&mut f, meta + 10, &3u16.to_le_bytes());
        let items: [([u8; 16], Vec<u8>); 3] = [
            (
                [
                    0x37, 0x67, 0xA1, 0xCA, 0x36, 0xFA, 0x43, 0x4D, 0xB3, 0xB6, 0x33, 0xF0, 0xAA,
                    0x44, 0xE7, 0x6B,
                ],
                [(mb as u32).to_le_bytes(), 0u32.to_le_bytes()].concat(),
            ),
            (
                [
                    0x24, 0x42, 0xA5, 0x2F, 0x1B, 0xCD, 0x76, 0x48, 0xB2, 0x11, 0x5D, 0xBE, 0xD8,
                    0x3B, 0xF4, 0xB8,
                ],
                (2 * mb as u64).to_le_bytes().to_vec(),
            ),
            (
                [
                    0x1D, 0xBF, 0x41, 0x81, 0x6F, 0xA9, 0x09, 0x47, 0xBA, 0x47, 0xF2, 0x33, 0xA8,
                    0xFA, 0xAB, 0x5F,
                ],
                512u32.to_le_bytes().to_vec(),
            ),
        ];
        for (i, (guid, value)) in items.iter().enumerate() {
            let e = meta + 32 + i * 32;
            let at = (64 << 10) + i * 16;
            put(&mut f, e, guid);
            put(&mut f, e + 16, &(at as u32).to_le_bytes());
            put(&mut f, meta + at, value);
        }
        // Block 0 is stored at 4 MB, block 1 is not there.
        put(&mut f, mb, &((4u64 << 20) | 6).to_le_bytes());
        let data = disk(mb);
        put(&mut f, 4 * mb, &data);
        let path = temp("disk.vhdx", &f);
        let mut expected = data;
        expected.resize(2 * mb, 0);
        assert_eq!(read_all(&path), expected);
        let _ = std::fs::remove_file(path);
    }

    /// One EWF segment holding `chunks`; `volume` only in the first, `done`
    /// only in the last.
    fn segment(
        number: u16,
        volume: Option<(u64, u32)>,
        chunks: &[(&[u8], bool)],
        last: bool,
    ) -> Vec<u8> {
        let mut f = EWF_SIGNATURE.to_vec();
        f.push(1);
        f.extend(number.to_le_bytes());
        f.extend([0, 0]);
        let section = |f: &mut Vec<u8>, kind: &str, body: &[u8], end: bool| {
            let at = f.len() as u64;
            let size = 76 + body.len() as u64;
            let mut head = vec![0u8; 76];
            put(&mut head, 0, kind.as_bytes());
            let next = if end { at } else { at + size };
            put(&mut head, 16, &next.to_le_bytes());
            put(&mut head, 24, &size.to_le_bytes());
            f.extend(head);
            f.extend(body);
        };
        if let Some((sectors, per_chunk)) = volume {
            let mut v = vec![0u8; 94];
            put(&mut v, 8, &per_chunk.to_le_bytes());
            put(&mut v, 12, &512u32.to_le_bytes());
            put(&mut v, 16, &sectors.to_le_bytes());
            section(&mut f, "volume", &v, false);
        }
        let first = f.len() as u64 + 76;
        let mut stored = Vec::new();
        let mut entries = Vec::new();
        for &(data, compress) in chunks {
            let offset = (first + stored.len() as u64) as u32;
            if compress {
                let mut z =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                z.write_all(data).unwrap();
                stored.extend(z.finish().unwrap());
                entries.extend((offset | 1 << 31).to_le_bytes());
            } else {
                stored.extend(data);
                stored.extend([0; 4]); // checksum
                entries.extend(offset.to_le_bytes());
            }
        }
        section(&mut f, "sectors", &stored, false);
        let mut table = vec![0u8; 24];
        put(&mut table, 0, &(chunks.len() as u32).to_le_bytes());
        table.extend(entries);
        section(&mut f, "table", &table, false);
        section(&mut f, if last { "done" } else { "next" }, &[], true);
        f
    }

    #[test]
    fn a_split_e01_reads_as_its_disk() {
        // 5 sectors per chunk of 2 sectors: the last chunk is short.
        let data = disk(5 * 512);
        let chunks: Vec<&[u8]> = data.chunks(1024).collect();
        let one = segment(
            1,
            Some((5, 2)),
            &[(chunks[0], true), (chunks[1], false)],
            false,
        );
        let two = segment(2, None, &[(chunks[2], true)], true);
        let first = temp("split.E01", &one);
        // Without its second part it must say so, not read short.
        assert!(open_image(&first)
            .err()
            .is_some_and(|e| e.to_string().contains("missing")));
        let second = temp("split.E02", &two);
        assert_eq!(read_all(&first), data);
        let _ = std::fs::remove_file(first);
        let _ = std::fs::remove_file(second);
    }

    #[test]
    fn anything_else_is_a_raw_copy() {
        let data = disk(8192);
        let path = temp("raw.img", &data);
        assert_eq!(read_all(&path), data);
        let _ = std::fs::remove_file(path);
    }
}
