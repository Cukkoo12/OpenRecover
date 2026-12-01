use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use crate::core::device::BlockDevice;
use crate::core::types::{
    FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

const SCAN_BLOCK: usize = 2 * 1024 * 1024; // 2 MB aligned read chunks
const MAX_CARVE_IMAGE: u64 = 50 * 1024 * 1024;
const MAX_CARVE_DOC: u64 = 128 * 1024 * 1024;
const MAX_CARVE_VIDEO: u64 = 4 * 1024 * 1024 * 1024;

fn is_sector_zero(sec: &[u8]) -> bool {
    let (prefix, aligned, suffix) = unsafe { sec.align_to::<u64>() };
    prefix.iter().all(|&b| b == 0)
        && aligned.iter().all(|&w| w == 0)
        && suffix.iter().all(|&b| b == 0)
}

/// Carve PNG exact size by walking chunks up to `IEND`.
fn carve_png_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let hdr = dev.read_at(start, 33).ok()?;
    if hdr.len() < 33 || &hdr[0..8] != b"\x89PNG\r\n\x1a\n" || &hdr[12..16] != b"IHDR" {
        return None;
    }
    let mut pos = 8u64;
    for _ in 0..8192 {
        let ch = dev.read_at(start + pos, 8).ok()?;
        if ch.len() < 8 {
            return None;
        }
        let len = u32::from_be_bytes(ch[0..4].try_into().unwrap()) as u64;
        let tag = &ch[4..8];
        if !tag.iter().all(|&b| b.is_ascii_alphabetic()) || len > MAX_CARVE_IMAGE {
            return None;
        }
        pos += 12 + len; // 4 len + 4 tag + payload + 4 crc
        if pos > MAX_CARVE_IMAGE {
            return None;
        }
        if tag == b"IEND" && len == 0 {
            return Some(pos);
        }
    }
    None
}

/// Carve JPEG size while skipping EXIF embedded thumbnails (`APPn`) and walking until SOS -> EOI.
fn carve_jpeg_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let head = dev.read_at(start, 1024).ok()?;
    if head.len() < 16 || head[0] != 0xFF || head[1] != 0xD8 || head[2] != 0xFF {
        return None;
    }
    let mut pos = 2usize;
    let mut buf = head;
    let mut loaded_off = start;
    let mut in_entropy = false;

    loop {
        while pos + 8 > buf.len() {
            let abs = loaded_off + pos as u64;
            if abs - start > MAX_CARVE_IMAGE {
                return None;
            }
            let next = dev.read_at(abs, 65536).ok()?;
            if next.is_empty() {
                return None;
            }
            loaded_off = abs;
            buf = next;
            pos = 0;
        }

        if !in_entropy {
            if buf[pos] != 0xFF {
                return None;
            }
            while pos < buf.len() && buf[pos] == 0xFF {
                pos += 1;
            }
            if pos >= buf.len() {
                continue;
            }
            let marker = buf[pos];
            pos += 1;
            if marker == 0xD9 {
                return Some((loaded_off + pos as u64) - start);
            }
            if marker == 0x00 || (0xD0..=0xD8).contains(&marker) {
                continue;
            }
            if pos + 2 > buf.len() {
                continue;
            }
            let seg_len = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
            if seg_len < 2 {
                return None;
            }
            pos += seg_len;
            if marker == 0xDA {
                // Start of Scan -> entropy-coded data follows until 0xFF 0xD9 (or RST/marker)
                in_entropy = true;
            }
        } else {
            // Fast search for 0xFF byte inside entropy stream
            if let Some(rel) = buf[pos..].iter().position(|&b| b == 0xFF) {
                pos += rel + 1;
                if pos >= buf.len() {
                    // Back up 1 byte so 0xFF stays at start of next chunk
                    pos -= 1;
                    let abs = loaded_off + pos as u64;
                    if abs - start > MAX_CARVE_IMAGE {
                        return None;
                    }
                    let next = dev.read_at(abs, 65536).ok()?;
                    if next.len() < 2 {
                        return None;
                    }
                    loaded_off = abs;
                    buf = next;
                    pos = 1;
                }
                let next_b = buf[pos];
                pos += 1;
                if next_b == 0xD9 {
                    return Some((loaded_off + pos as u64) - start);
                }
                // 0x00 (byte stuffing), 0xFF (padding), 0xD0..0xD7 (RSTn) remain in entropy
                if next_b != 0x00 && next_b != 0xFF && !(0xD0..=0xD7).contains(&next_b) {
                    // Back up onto marker if another scan header appears (progressive JPEG)
                    pos -= 2;
                    in_entropy = false;
                }
            } else {
                let abs = loaded_off + buf.len() as u64;
                if abs - start > MAX_CARVE_IMAGE {
                    return None;
                }
                let next = dev.read_at(abs, 65536).ok()?;
                if next.is_empty() {
                    return None;
                }
                loaded_off = abs;
                buf = next;
                pos = 0;
            }
        }
    }
}

fn carve_riff_size(sec: &[u8]) -> Option<(&'static str, &'static str, u64)> {
    if sec.len() < 12 || &sec[0..4] != b"RIFF" {
        return None;
    }
    let body_sz = u32::from_le_bytes(sec[4..8].try_into().unwrap()) as u64;
    if body_sz < 16 || body_sz + 8 > MAX_CARVE_VIDEO {
        return None;
    }
    let kind = &sec[8..12];
    match kind {
        b"WEBP" => Some(("webp", "WEBP", body_sz + 8)),
        b"WAVE" => Some(("wav", "WAV", body_sz + 8)),
        b"AVI " => Some(("avi", "AVI", body_sz + 8)),
        _ => None,
    }
}

fn carve_mp4_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let hdr = dev.read_at(start, 32).ok()?;
    if hdr.len() < 16 || &hdr[4..8] != b"ftyp" {
        return None;
    }
    let mut pos = 0u64;
    let mut saw_moov_or_mdat = false;
    for _ in 0..256 {
        let b = dev.read_at(start + pos, 16).ok()?;
        if b.len() < 8 {
            break;
        }
        let sz32 = u32::from_be_bytes(b[0..4].try_into().unwrap()) as u64;
        let box_type = &b[4..8];
        if !box_type.iter().all(|&c| (0x20..=0x7E).contains(&c)) {
            break;
        }
        let atom_sz = if sz32 == 1 && b.len() == 16 {
            u64::from_be_bytes(b[8..16].try_into().unwrap())
        } else {
            sz32
        };
        if atom_sz < 8 || pos + atom_sz > MAX_CARVE_VIDEO {
            break;
        }
        if box_type == b"moov" || box_type == b"mdat" {
            saw_moov_or_mdat = true;
        }
        pos += atom_sz;
    }
    if saw_moov_or_mdat && pos >= 64 {
        Some(pos)
    } else {
        None
    }
}

fn carve_sqlite_size(sec: &[u8], total_dev: u64, start: u64) -> Option<u64> {
    if sec.len() < 64 || &sec[0..16] != b"SQLite format 3\0" {
        return None;
    }
    let mut page_sz = u16::from_be_bytes([sec[16], sec[17]]) as u64;
    if page_sz == 1 {
        page_sz = 65536;
    }
    if !page_sz.is_power_of_two() || page_sz < 512 {
        return None;
    }
    let page_cnt = u32::from_be_bytes(sec[28..32].try_into().unwrap()) as u64;
    let sz = page_sz.saturating_mul(page_cnt);
    if sz >= 512 && start + sz <= total_dev && sz <= MAX_CARVE_DOC {
        Some(sz)
    } else {
        None
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn carve_marker_end(
    dev: &dyn BlockDevice,
    start: u64,
    end_marker: &[u8],
    extra_after: usize,
    max_sz: u64,
) -> Option<u64> {
    let mut pos = 0u64;
    let chunk_sz = 256 * 1024usize;
    let overlap = end_marker.len() + 16;
    while pos < max_sz {
        let read_len = chunk_sz.min((max_sz - pos) as usize);
        let buf = dev.read_at(start + pos, read_len).ok()?;
        if buf.len() < end_marker.len() {
            break;
        }
        if let Some(hit) = find_bytes(&buf, end_marker) {
            return Some(pos + hit as u64 + end_marker.len() as u64 + extra_after as u64);
        }
        if buf.len() < read_len {
            break;
        }
        pos += (buf.len().saturating_sub(overlap)) as u64;
    }
    None
}

/// Line ending after a PDF's `%%EOF`: "\r\n" = 2, "\n" or "\r" = 1, none = 0.
/// Assuming a fixed 2 bytes added a stray byte to PDFs ending in "\n".
fn pdf_eol_len(dev: &dyn BlockDevice, at: u64) -> u64 {
    match dev.read_at(at, 2).unwrap_or_default().as_slice() {
        [b'\r', b'\n'] => 2,
        [b'\n', ..] | [b'\r', ..] => 1,
        _ => 0,
    }
}

fn carve_zip_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    // Locate End of Central Directory PK\x05\x06 and add comment length at +20..22
    let mut pos = 0u64;
    let chunk_sz = 256 * 1024usize;
    while pos < MAX_CARVE_DOC {
        let buf = dev.read_at(start + pos, chunk_sz).ok()?;
        if buf.len() < 22 {
            break;
        }
        if let Some(hit) = find_bytes(&buf, b"PK\x05\x06") {
            if hit + 22 <= buf.len() {
                let comment_len = u16::from_le_bytes([buf[hit + 20], buf[hit + 21]]) as u64;
                return Some(pos + hit as u64 + 22 + comment_len);
            }
        }
        if buf.len() < chunk_sz {
            break;
        }
        pos += (buf.len() - 24) as u64;
    }
    None
}

// ----------------------------------------------------------------------------
// Additional formats: 7z, RAR, MKV/WebM, MP3, OLE (DOC/XLS/PPT), TIFF-based RAW.
// Every function returns the exact (or structurally bounded) file size, never a
// guess, so recovered files are neither cut short nor padded with junk.
// ----------------------------------------------------------------------------

const MAX_CARVE_ARCHIVE: u64 = 4 * 1024 * 1024 * 1024;
const MAX_CARVE_RAW: u64 = 256 * 1024 * 1024;

/// 7-Zip: the signature header stores where the trailing header ends.
fn carve_7z_size(sec: &[u8], total: u64, start: u64) -> Option<u64> {
    if sec.len() < 32 || !sec.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return None;
    }
    let next_off = u64::from_le_bytes(sec[12..20].try_into().ok()?);
    let next_len = u64::from_le_bytes(sec[20..28].try_into().ok()?);
    let size = 32u64.checked_add(next_off)?.checked_add(next_len)?;
    (next_len > 0 && size <= MAX_CARVE_ARCHIVE && start + size <= total).then_some(size)
}

/// RAR 5.x variable-length integer (7 bits per byte, high bit = continue).
fn rar_vint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *buf.get(*pos)?;
        *pos += 1;
        value |= u64::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// RAR 4 and 5: walk the block headers until the end-of-archive block.
fn carve_rar_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let sig = dev.read_at(start, 8).ok()?;
    if sig.starts_with(b"Rar!\x1A\x07\x01\x00") {
        let mut pos = 8u64;
        for _ in 0..1_000_000 {
            let h = dev.read_at(start + pos, 32).ok()?;
            let mut p = 4usize; // CRC32
            let header_size = rar_vint(&h, &mut p)?;
            let header_start = p;
            let kind = rar_vint(&h, &mut p)?;
            let flags = rar_vint(&h, &mut p)?;
            if flags & 0x01 != 0 {
                rar_vint(&h, &mut p)?; // extra area size (inside header_size)
            }
            let data_size = if flags & 0x02 != 0 {
                rar_vint(&h, &mut p)?
            } else {
                0
            };
            if header_size == 0 || header_size > 2 * 1024 * 1024 {
                return None;
            }
            pos = pos
                .checked_add(header_start as u64)?
                .checked_add(header_size)?
                .checked_add(data_size)?;
            if pos > MAX_CARVE_ARCHIVE {
                return None;
            }
            if kind == 5 {
                return Some(pos);
            }
        }
        None
    } else if sig.starts_with(b"Rar!\x1A\x07\x00") {
        let mut pos = 7u64;
        for _ in 0..1_000_000 {
            let h = dev.read_at(start + pos, 11).ok()?;
            if h.len() < 7 {
                return None;
            }
            let kind = h[2];
            let flags = u16::from_le_bytes([h[3], h[4]]);
            let head_size = u16::from_le_bytes([h[5], h[6]]) as u64;
            if head_size < 7 || !(0x72..=0x7B).contains(&kind) {
                return None;
            }
            let add_size = if flags & 0x8000 != 0 && h.len() >= 11 {
                u32::from_le_bytes(h[7..11].try_into().ok()?) as u64
            } else {
                0
            };
            pos += head_size + add_size;
            if pos > MAX_CARVE_ARCHIVE {
                return None;
            }
            if kind == 0x7B {
                return Some(pos);
            }
        }
        None
    } else {
        None
    }
}

/// EBML variable-length size; returns (value, length). All-ones = unknown size.
fn ebml_vint(buf: &[u8], pos: usize) -> Option<(u64, usize)> {
    let first = *buf.get(pos)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let mut value = u64::from(first) & (0xFF >> len);
    for i in 1..len {
        value = (value << 8) | u64::from(*buf.get(pos + i)?);
    }
    let unknown = value == (1u64 << (7 * len)) - 1;
    (!unknown).then_some((value, len))
}

/// Matroska / WebM: EBML header followed by one Segment with a known size.
fn carve_mkv_size(dev: &dyn BlockDevice, start: u64) -> Option<(&'static str, &'static str, u64)> {
    let h = dev.read_at(start, 256).ok()?;
    if !h.starts_with(b"\x1A\x45\xDF\xA3") {
        return None;
    }
    let (ebml_len, l) = ebml_vint(&h, 4)?;
    let seg = 4 + l + ebml_len as usize;
    if h.get(seg..seg + 4)? != b"\x18\x53\x80\x67" {
        return None;
    }
    let (seg_len, l2) = ebml_vint(&h, seg + 4)?;
    let size = (seg + 4 + l2) as u64 + seg_len;
    if size > MAX_CARVE_ARCHIVE {
        return None;
    }
    let header = &h[4 + l..seg];
    if find_bytes(header, b"webm").is_some() {
        Some(("webm", "WEBM", size))
    } else {
        Some(("mkv", "MKV", size))
    }
}

/// Length in bytes of the MPEG audio frame whose 4-byte header starts at `h`.
fn mpeg_frame_len(h: &[u8]) -> Option<u64> {
    if h.len() < 4 || h[0] != 0xFF || h[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (h[1] >> 3) & 0x03; // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
    let layer = (h[1] >> 1) & 0x03; // 1 = Layer III
    let br_idx = (h[2] >> 4) as usize;
    let sr_idx = ((h[2] >> 2) & 0x03) as usize;
    let padding = u64::from((h[2] >> 1) & 0x01);
    if version == 1 || layer != 1 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    const BR_V1: [u64; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const BR_V2: [u64; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    const SR: [[u64; 3]; 4] = [
        [11025, 12000, 8000],
        [0, 0, 0],
        [22050, 24000, 16000],
        [44100, 48000, 32000],
    ];
    let sample_rate = SR[version as usize][sr_idx];
    let (bitrate, coef) = if version == 3 {
        (BR_V1[br_idx] * 1000, 144)
    } else {
        (BR_V2[br_idx] * 1000, 72)
    };
    Some(coef * bitrate / sample_rate + padding)
}

/// MP3 with an ID3v2 tag: skip the tag, then count consecutive Layer III frames
/// (plus a trailing ID3v1 "TAG" block if present).
fn carve_mp3_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let h = dev.read_at(start, 10).ok()?;
    if h.len() < 10 || !h.starts_with(b"ID3") || h[3] > 4 {
        return None;
    }
    let syncsafe = h[6..10].iter().try_fold(0u64, |acc, &b| {
        (b < 0x80).then_some((acc << 7) | u64::from(b))
    })?;
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    let mut pos = 10 + syncsafe + footer;
    let mut frames = 0u32;
    let mut buf = Vec::new();
    let mut buf_off = 0u64;
    loop {
        if pos + 4 > buf_off + buf.len() as u64 {
            buf = dev.read_at(start + pos, 256 * 1024).ok()?;
            buf_off = pos;
            if buf.len() < 4 {
                break;
            }
        }
        let i = (pos - buf_off) as usize;
        match mpeg_frame_len(&buf[i..]) {
            Some(len) if len >= 24 => {
                pos += len;
                frames += 1;
                if pos > MAX_CARVE_DOC {
                    return None;
                }
            }
            _ => break,
        }
    }
    if frames < 8 {
        return None;
    }
    if dev.read_at(start + pos, 3).ok()?.as_slice() == b"TAG" {
        pos += 128;
    }
    Some(pos)
}

/// OLE compound file (DOC / XLS / PPT / MSG): size from the highest sector the
/// FAT uses; the type from the stream names in the first directory sector.
fn carve_ole(dev: &dyn BlockDevice, start: u64) -> Option<(&'static str, &'static str, u64)> {
    let h = dev.read_at(start, 512).ok()?;
    if h.len() < 512 || !h.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        return None;
    }
    let shift = u16::from_le_bytes([h[30], h[31]]);
    if shift != 9 && shift != 12 {
        return None;
    }
    let sector = 1u64 << shift;
    let fat_sectors = u32::from_le_bytes(h[44..48].try_into().ok()?).min(109) as usize;
    let dir_start = u32::from_le_bytes(h[48..52].try_into().ok()?);
    let sector_off = |s: u32| start + sector + u64::from(s) * sector;

    let mut highest = u64::from(dir_start);
    for k in 0..fat_sectors {
        let fs = u32::from_le_bytes(h[76 + k * 4..80 + k * 4].try_into().ok()?);
        if fs >= 0xFFFF_FFFA {
            break;
        }
        highest = highest.max(u64::from(fs));
        let fat = dev.read_at(sector_off(fs), sector as usize).ok()?;
        for (i, e) in fat.as_chunks::<4>().0.iter().enumerate() {
            if u32::from_le_bytes(*e) != 0xFFFF_FFFF {
                highest = highest.max((k as u64) * (sector / 4) + i as u64);
            }
        }
    }
    let size = (highest + 2) * sector;
    if size > MAX_CARVE_DOC {
        return None;
    }

    let dir = dev.read_at(sector_off(dir_start), sector as usize).ok()?;
    let names: Vec<String> = dir
        .as_chunks::<128>()
        .0
        .iter()
        .map(|e| {
            let len = (u16::from_le_bytes([e[64], e[65]]) as usize).min(64) / 2;
            let units: Vec<u16> = e[..len * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|&c| c != 0)
                .collect();
            String::from_utf16_lossy(&units)
        })
        .collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    let (ext, folder) = if has("WordDocument") {
        ("doc", "DOC")
    } else if has("Workbook") || has("Book") {
        ("xls", "XLS")
    } else if has("PowerPoint Document") {
        ("ppt", "PPT")
    } else if names.iter().any(|n| n.starts_with("__substg1.0_")) {
        ("msg", "MSG")
    } else {
        return None;
    };
    Some((ext, folder, size))
}

/// TIFF-based camera RAW (CR2 / NEF / ARW / DNG): follow every IFD (including
/// EXIF and sub-IFDs) and take the furthest byte any tag points at.
fn carve_tiff_raw(
    dev: &dyn BlockDevice,
    sec: &[u8],
    start: u64,
) -> Option<(&'static str, &'static str, u64)> {
    let le = match sec.get(0..4)? {
        b"II*\x00" => true,
        b"MM\x00*" => false,
        _ => return None,
    };
    let u16_at = |b: &[u8], o: usize| -> Option<u64> {
        let v = b.get(o..o + 2)?;
        Some(u64::from(if le {
            u16::from_le_bytes([v[0], v[1]])
        } else {
            u16::from_be_bytes([v[0], v[1]])
        }))
    };
    let u32_at = |b: &[u8], o: usize| -> Option<u64> {
        let v: [u8; 4] = b.get(o..o + 4)?.try_into().ok()?;
        Some(u64::from(if le {
            u32::from_le_bytes(v)
        } else {
            u32::from_be_bytes(v)
        }))
    };
    let is_cr2 = sec.get(8..11) == Some(b"CR\x02");

    let mut end = 8u64;
    let mut make = String::new();
    let mut is_dng = false;
    let mut queue = vec![u32_at(sec, 4)?];
    let mut seen = std::collections::HashSet::new();
    let (mut strip_offs, mut strip_lens): (Vec<u64>, Vec<u64>) = (Vec::new(), Vec::new());

    while let Some(ifd) = queue.pop() {
        if !(8..=MAX_CARVE_RAW).contains(&ifd) || !seen.insert(ifd) || seen.len() > 64 {
            continue;
        }
        let head = dev.read_at(start + ifd, 2).ok()?;
        let count = u16_at(&head, 0)?;
        if count == 0 || count > 512 {
            return None;
        }
        let table = dev
            .read_at(start + ifd + 2, (count * 12 + 4) as usize)
            .ok()?;
        end = end.max(ifd + 2 + count * 12 + 4);
        for i in 0..count as usize {
            let e = i * 12;
            let tag = u16_at(&table, e)?;
            let kind = u16_at(&table, e + 2)?;
            let n = u32_at(&table, e + 4)?;
            let unit = match kind {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ => return None,
            };
            let bytes = n.checked_mul(unit)?;
            let value = u32_at(&table, e + 8)?;
            if bytes > 4 {
                end = end.max(value.checked_add(bytes)?);
            }
            let read_values = |dev: &dyn BlockDevice| -> Option<Vec<u64>> {
                let raw = if bytes > 4 {
                    dev.read_at(start + value, bytes.min(64 * 1024) as usize)
                        .ok()?
                } else {
                    table[e + 8..e + 12].to_vec()
                };
                Some(
                    raw.chunks_exact(unit as usize)
                        .filter_map(|c| {
                            if unit == 2 {
                                u16_at(c, 0)
                            } else {
                                u32_at(c, 0)
                            }
                        })
                        .collect(),
                )
            };
            match tag {
                271 => {
                    let raw = if bytes > 4 {
                        dev.read_at(start + value, bytes.min(64) as usize).ok()?
                    } else {
                        table[e + 8..e + 12].to_vec()
                    };
                    make = String::from_utf8_lossy(&raw).to_ascii_uppercase();
                }
                273 | 324 | 513 => strip_offs.extend(read_values(dev)?),
                279 | 325 | 514 => strip_lens.extend(read_values(dev)?),
                330 | 34665 => queue.extend(read_values(dev)?),
                50706 => is_dng = true,
                _ => {}
            }
        }
        if let Some(next) = u32_at(&table, (count * 12) as usize) {
            if next != 0 {
                queue.push(next);
            }
        }
    }
    for (o, l) in strip_offs.iter().zip(strip_lens.iter()) {
        end = end.max(o.saturating_add(*l));
    }
    if end <= 1024 || end > MAX_CARVE_RAW {
        return None;
    }
    let (ext, folder) = if is_cr2 || make.contains("CANON") {
        ("cr2", "CR2")
    } else if is_dng {
        ("dng", "DNG")
    } else if make.contains("NIKON") {
        ("nef", "NEF")
    } else if make.contains("SONY") {
        ("arw", "ARW")
    } else {
        return None; // plain TIFF scans / faxes: too many false positives
    };
    Some((ext, folder, end))
}

/// Picks the real container type of an ISO-BMFF (`ftyp`) file from its major brand.
/// iPhone photos (HEIC), QuickTime (MOV) and M4A share the `ftyp` signature with
/// MP4, so labelling every hit ".mp4" left them unopenable after recovery.
fn classify_isobmff(major_brand: &[u8]) -> (&'static str, &'static str) {
    match major_brand {
        b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => {
            ("heic", "HEIC")
        }
        b"avif" | b"avis" => ("avif", "AVIF"),
        b"qt  " => ("mov", "MOV"),
        b"M4A " | b"M4B " | b"M4P " => ("m4a", "M4A"),
        b"crx " => ("cr3", "CR3"),
        b if b.starts_with(b"3g") => ("3gp", "3GP"),
        _ => ("mp4", "MP4"),
    }
}

/// Tells Office Open XML, OpenDocument, EPUB and APK files apart from plain ZIPs
/// by peeking at entry names at the start of the archive and in its central directory.
fn classify_zip(dev: &dyn BlockDevice, start: u64, size: u64) -> (&'static str, &'static str) {
    const PEEK: u64 = 64 * 1024;
    let head = dev
        .read_at(start, PEEK.min(size) as usize)
        .unwrap_or_default();

    // OpenDocument / EPUB: the first entry is an uncompressed "mimetype" file.
    if head.len() > 38 && &head[30..38] == b"mimetype" {
        let body = &head[38..head.len().min(38 + 80)];
        let kinds: [(&[u8], (&'static str, &'static str)); 4] = [
            (b"application/vnd.oasis.opendocument.text", ("odt", "ODT")),
            (
                b"application/vnd.oasis.opendocument.spreadsheet",
                ("ods", "ODS"),
            ),
            (
                b"application/vnd.oasis.opendocument.presentation",
                ("odp", "ODP"),
            ),
            (b"application/epub+zip", ("epub", "EPUB")),
        ];
        for (mime, kind) in kinds {
            if body.starts_with(mime) {
                return kind;
            }
        }
    }

    let tail_len = PEEK.min(size);
    let tail = dev
        .read_at(start + size - tail_len, tail_len as usize)
        .unwrap_or_default();
    let has =
        |needle: &[u8]| find_bytes(&head, needle).is_some() || find_bytes(&tail, needle).is_some();
    if has(b"word/document.xml") {
        ("docx", "DOCX")
    } else if has(b"xl/workbook.xml") {
        ("xlsx", "XLSX")
    } else if has(b"ppt/presentation.xml") {
        ("pptx", "PPTX")
    } else if has(b"AndroidManifest.xml") && has(b"classes.dex") {
        ("apk", "APK")
    } else {
        ("zip", "ZIP")
    }
}

/// A signature hit found by a worker: offset, extension, folder label, carved size.
type Hit = (u64, &'static str, &'static str, u64);

/// Checks a single sector start for a known file signature and, if found, works out
/// the carved size. `sec` holds the bytes from `abs_off` onward (at least 64 bytes).
fn detect_at(
    dev: &dyn BlockDevice,
    sec: &[u8],
    abs_off: u64,
    total: u64,
) -> Option<(&'static str, &'static str, u64)> {
    if sec.starts_with(b"\xFF\xD8\xFF") {
        carve_jpeg_size(dev, abs_off).map(|s| ("jpg", "JPG", s))
    } else if sec.starts_with(b"\x89PNG\r\n\x1a\n") {
        carve_png_size(dev, abs_off).map(|s| ("png", "PNG", s))
    } else if sec.starts_with(b"GIF87a") || sec.starts_with(b"GIF89a") {
        carve_marker_end(dev, abs_off, b"\x00;", 0, MAX_CARVE_IMAGE).map(|s| ("gif", "GIF", s))
    } else if sec.starts_with(b"BM") && sec.len() >= 18 {
        let bmp_sz = u32::from_le_bytes(sec[2..6].try_into().unwrap()) as u64;
        let dib_sz = u32::from_le_bytes(sec[14..18].try_into().unwrap());
        if matches!(dib_sz, 12 | 40 | 52 | 56 | 108 | 124)
            && bmp_sz > 64
            && bmp_sz <= MAX_CARVE_IMAGE
            && abs_off + bmp_sz <= total
        {
            Some(("bmp", "BMP", bmp_sz))
        } else {
            None
        }
    } else if sec.starts_with(b"RIFF") {
        carve_riff_size(sec)
    } else if sec.len() >= 12 && &sec[4..8] == b"ftyp" {
        let (ext, folder) = classify_isobmff(&sec[8..12]);
        carve_mp4_size(dev, abs_off).map(|s| (ext, folder, s))
    } else if sec.starts_with(b"%PDF-") {
        carve_marker_end(dev, abs_off, b"%%EOF", 0, MAX_CARVE_DOC)
            .map(|s| ("pdf", "PDF", s + pdf_eol_len(dev, abs_off + s)))
    } else if sec.starts_with(b"PK\x03\x04") {
        carve_zip_size(dev, abs_off).map(|s| {
            let (ext, folder) = classify_zip(dev, abs_off, s);
            (ext, folder, s)
        })
    } else if sec.starts_with(b"SQLite format 3\0") {
        carve_sqlite_size(sec, total, abs_off).map(|s| ("sqlite", "SQLite", s))
    } else if sec.starts_with(b"7z\xBC\xAF\x27\x1C") {
        carve_7z_size(sec, total, abs_off).map(|s| ("7z", "7Z", s))
    } else if sec.starts_with(b"Rar!\x1A\x07") {
        carve_rar_size(dev, abs_off).map(|s| ("rar", "RAR", s))
    } else if sec.starts_with(b"\x1A\x45\xDF\xA3") {
        carve_mkv_size(dev, abs_off)
    } else if sec.starts_with(b"ID3") {
        carve_mp3_size(dev, abs_off).map(|s| ("mp3", "MP3", s))
    } else if sec.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        carve_ole(dev, abs_off)
    } else if sec.starts_with(b"II*\x00") || sec.starts_with(b"MM\x00*") {
        carve_tiff_raw(dev, sec, abs_off)
    } else {
        None
    }
}

/// Scans every sector start of one block read from `block_off` and records each hit.
#[allow(clippy::too_many_arguments)]
fn scan_block(
    dev: &dyn BlockDevice,
    block_off: u64,
    buf: &[u8],
    step: usize,
    total: u64,
    cancel: &AtomicBool,
    hits: &mut Vec<Hit>,
    hit_count: &AtomicUsize,
) {
    let mut in_buf = 0usize;
    while in_buf + 64 <= buf.len() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let sec = &buf[in_buf..];
        if !is_sector_zero(&sec[..sec.len().min(step)]) {
            let abs_off = block_off + in_buf as u64;
            if let Some((ext, folder, size)) = detect_at(dev, sec, abs_off, total) {
                hits.push((abs_off, ext, folder, size));
                hit_count.fetch_add(1, Ordering::Relaxed);
            }
        }
        in_buf += step;
    }
}

/// Keeps hits in disk order and drops any that start inside a file already carved
/// (e.g. EXIF thumbnails inside a JPEG), matching a front-to-back sequential scan.
fn select_hits(mut hits: Vec<Hit>, step: usize) -> Vec<Hit> {
    hits.sort_unstable_by_key(|h| h.0);
    let step = step as u64;
    let mut next_allowed = 0u64;
    let mut kept = Vec::with_capacity(hits.len());
    for h in hits {
        if h.0 < next_allowed {
            continue;
        }
        let advance = h.3.div_ceil(step).max(1) * step;
        next_allowed = h.0 + advance;
        kept.push(h);
    }
    kept
}

fn hit_to_entry(seq: usize, (abs_off, ext, folder, size): Hit) -> RecoveredEntry {
    let name = format!("carved_{:06}.{}", seq, ext);
    let rel_path = format!("_DeepCarve/{}/{}", folder, name);
    let folder_path = format!("_DeepCarve/{}", folder);
    RecoveredEntry {
        id: 1_000_000_000u64 + (seq as u64 - 1),
        name,
        rel_path_lower: rel_path.to_ascii_lowercase(),
        rel_path,
        folder_path,
        ext: ext.to_string(),
        size,
        modified_unix: 0,
        fs_kind: FileSystemKind::RawCarved,
        health: FileHealth::Intact,
        category: FileCategory::from_ext(ext),
        source_desc: format!("Carved @ 0x{:X}", abs_off),
        payload: FilePayload::Extents {
            runs: vec![(Some(abs_off), size)],
            unit_bytes: 1,
            file_size: size,
            compressed: false,
            compression_unit_bytes: 0,
        },
    }
}

/// Number of signature-scanning workers. One extra thread does the sequential reads.
fn carve_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .saturating_sub(1)
        .clamp(1, 7)
}

/// Deep sector-aligned signature scanner across any disk, partition, or raw `.img` file.
///
/// Pipeline: one reader thread streams the device front-to-back in `SCAN_BLOCK`
/// chunks (keeps HDD access sequential), worker threads search each chunk for
/// signatures and size the hits, and the calling thread reports progress. Hits are
/// then filtered in disk order so results match a single-threaded scan.
pub fn scan_carve(
    dev: &Arc<dyn BlockDevice>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let total = dev.total_size();
    let step = dev.sector_size().max(512) as usize;
    let workers = carve_workers();

    let scanned = AtomicU64::new(0);
    let hit_count = AtomicUsize::new(0);
    let read_error: Mutex<Option<io::Error>> = Mutex::new(None);
    // Bounded queue caps memory at roughly (2 * workers + 1) blocks in flight.
    let (block_tx, block_rx) = mpsc::sync_channel::<(u64, Vec<u8>)>(workers);
    let block_rx = Mutex::new(block_rx);
    let dev_ref: &dyn BlockDevice = dev.as_ref();

    let mut hits: Vec<Hit> = std::thread::scope(|s| {
        let read_error = &read_error;
        s.spawn(move || {
            let mut offset = 0u64;
            while offset < total && !cancel.load(Ordering::Relaxed) {
                let read_len = SCAN_BLOCK.min((total - offset) as usize);
                match dev_ref.read_at(offset, read_len) {
                    Ok(buf) if !buf.is_empty() => {
                        let n = buf.len() as u64;
                        if block_tx.send((offset, buf)).is_err() {
                            break;
                        }
                        offset += n;
                    }
                    Ok(_) => break,
                    Err(e) => {
                        *read_error
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
                        break;
                    }
                }
            }
            // Dropping the sender lets workers drain the queue and exit.
        });

        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let (block_rx, scanned, hit_count) = (&block_rx, &scanned, &hit_count);
                s.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        // A poisoned lock still holds a usable receiver.
                        let msg = block_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .recv();
                        let Ok((off, buf)) = msg else { break };
                        // A parser bug on odd data must not kill the worker: with every
                        // worker gone the reader would block on the full queue forever.
                        // The block's hits are lost, the scan goes on.
                        let mut block_hits = Vec::new();
                        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            scan_block(
                                dev_ref,
                                off,
                                &buf,
                                step,
                                total,
                                cancel,
                                &mut block_hits,
                                hit_count,
                            )
                        }))
                        .is_ok();
                        if ok {
                            local.append(&mut block_hits);
                        }
                        scanned.fetch_add(buf.len() as u64, Ordering::Relaxed);
                    }
                    local
                })
            })
            .collect();

        let report = |cb: &mut dyn FnMut(ScanEvent)| {
            let done = scanned.load(Ordering::Relaxed).min(total);
            cb(ScanEvent::Progress {
                stage: "Deep Carving".to_string(),
                fraction: done as f32 / total.max(1) as f32,
                found_count: hit_count.load(Ordering::Relaxed),
                detail: format!("{}/{} MB", done / (1024 * 1024), total / (1024 * 1024)),
            });
        };
        while !handles.iter().all(|h| h.is_finished()) {
            report(progress_cb);
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        report(progress_cb);

        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    if let Some(e) = read_error
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(e);
    }
    hits = select_hits(hits, step);
    let entries = hits
        .into_iter()
        .enumerate()
        .map(|(i, h)| hit_to_entry(i + 1, h))
        .collect();
    Ok((entries, Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn test_carver_extracts_png_jpeg_and_pdf_with_exact_sizes() {
        let mut disk = vec![0u8; 64 * 512];

        // 1) PNG at sector 4 (offset 2048)
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0u8; 13]);
        png.extend_from_slice(&[0u8; 4]); // CRC
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        disk[2048..2048 + png.len()].copy_from_slice(&png);

        // 2) JPEG with embedded APP1 thumbnail containing FF D8..FF D9 at sector 10 (5120)
        let mut jpg = Vec::new();
        jpg.extend_from_slice(&[0xFF, 0xD8]);
        // APP1 segment of length 10 containing fake embedded thumbnail FF D8 FF D9
        jpg.extend_from_slice(&[
            0xFF, 0xE1, 0x00, 0x0A, b'E', b'x', 0xFF, 0xD8, 0xFF, 0xD9, 0x00, 0x00,
        ]);
        // SOS segment length 4 + entropy payload + stuffed FF 00 + real EOI FF D9
        jpg.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x04, 0x01, 0x02, 0x11, 0xFF, 0x00, 0x22, 0xFF, 0xD9,
        ]);
        disk[5120..5120 + jpg.len()].copy_from_slice(&jpg);

        // 3) PDF at sector 20 (10240)
        let pdf = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n%%EOF\r\n";
        disk[10240..10240 + pdf.len()].copy_from_slice(pdf);

        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let cancel = AtomicBool::new(false);
        let (entries, _) = scan_carve(&dev, &cancel, &mut |_| {}).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].ext, "png");
        assert_eq!(entries[0].size, png.len() as u64);
        assert_eq!(
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1024).unwrap(),
            png
        );
        assert_eq!(entries[1].ext, "jpg");
        assert_eq!(entries[1].size, jpg.len() as u64);
        assert_eq!(
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[1], 1024).unwrap(),
            jpg
        );
        assert_eq!(entries[2].ext, "pdf");
        assert_eq!(entries[2].size, pdf.len() as u64);
        assert_eq!(
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[2], 1024).unwrap(),
            pdf
        );
    }

    /// Minimal valid PNG whose total length is controlled by one IDAT chunk.
    fn make_png(payload_len: usize) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0u8; 13 + 4]);
        png.extend_from_slice(&(payload_len as u32).to_be_bytes());
        png.extend_from_slice(b"IDAT");
        png.extend(std::iter::repeat_n(0xA5u8, payload_len));
        png.extend_from_slice(&[0u8; 4]);
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        png
    }

    fn make_pdf(body_len: usize) -> Vec<u8> {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        pdf.extend(std::iter::repeat_n(b'x', body_len));
        pdf.extend_from_slice(b"\n%%EOF\r\n");
        pdf
    }

    fn scan(disk: Vec<u8>) -> Vec<(u64, String, u64)> {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let (entries, _) = scan_carve(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        for (i, e) in entries.iter().enumerate() {
            assert_eq!(e.name, format!("carved_{:06}.{}", i + 1, e.ext));
        }
        entries
            .iter()
            .map(|e| match &e.payload {
                FilePayload::Extents { runs, .. } => (runs[0].0.unwrap(), e.ext.clone(), e.size),
                _ => unreachable!(),
            })
            .collect()
    }

    /// Straightforward single-threaded reference: visit sector starts front to back
    /// and jump past every carved file.
    fn reference_scan(disk: &[u8]) -> Vec<(u64, String, u64)> {
        let dev = MemDev(disk.to_vec());
        let total = disk.len() as u64;
        let mut out = Vec::new();
        let mut off = 0usize;
        while off + 64 <= disk.len() {
            if let Some((ext, _, size)) = detect_at(&dev, &disk[off..], off as u64, total) {
                out.push((off as u64, ext.to_string(), size));
                off += (size as usize).div_ceil(512).max(1) * 512;
            } else {
                off += 512;
            }
        }
        out
    }

    #[test]
    fn test_file_crossing_block_boundary_does_not_hide_the_next_one() {
        // Regression: the old loop skipped an extra SCAN_BLOCK after any file that
        // ran past the end of a 2 MB read, losing files packed right behind it.
        let mut disk = vec![0u8; 3 * SCAN_BLOCK];
        let first = make_png(40_000);
        let first_off = SCAN_BLOCK - 8 * 512; // starts in block 0, ends in block 1
        disk[first_off..first_off + first.len()].copy_from_slice(&first);
        let second = make_pdf(3_000);
        let second_off = (first_off + first.len()).div_ceil(512) * 512;
        disk[second_off..second_off + second.len()].copy_from_slice(&second);

        let found = scan(disk);
        assert_eq!(
            found,
            vec![
                (first_off as u64, "png".to_string(), first.len() as u64),
                (second_off as u64, "pdf".to_string(), second.len() as u64),
            ]
        );
    }

    /// ISO-BMFF file: `ftyp` with the given major brand, a `meta` box and an `mdat` box.
    fn make_isobmff(brand: &[u8; 4]) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&24u32.to_be_bytes());
        f.extend_from_slice(b"ftyp");
        f.extend_from_slice(brand);
        f.extend_from_slice(&[0, 0, 0, 0]);
        f.extend_from_slice(b"mif1heic");
        f.extend_from_slice(&32u32.to_be_bytes());
        f.extend_from_slice(b"meta");
        f.extend_from_slice(&[0x11; 24]);
        f.extend_from_slice(&64u32.to_be_bytes());
        f.extend_from_slice(b"mdat");
        f.extend_from_slice(&[0x22; 56]);
        f
    }

    /// ZIP with one local header naming `entry` and a valid end-of-central-directory.
    fn make_zip(entry: &[u8], data: &[u8]) -> Vec<u8> {
        let mut z = b"PK\x03\x04".to_vec();
        z.extend_from_slice(&[0u8; 22]);
        z.extend_from_slice(&(entry.len() as u16).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(entry);
        z.extend_from_slice(data);
        z.extend_from_slice(b"PK\x05\x06");
        z.extend_from_slice(&[0u8; 18]);
        z
    }

    fn make_7z() -> Vec<u8> {
        let mut f = b"7z\xBC\xAF\x27\x1C\x00\x04".to_vec();
        f.extend_from_slice(&[0u8; 4]); // start header CRC
        f.extend_from_slice(&100u64.to_le_bytes()); // next header offset
        f.extend_from_slice(&20u64.to_le_bytes()); // next header size
        f.extend_from_slice(&[0u8; 4]);
        f.resize(32 + 100 + 20, 0x37);
        f
    }

    fn make_rar5() -> Vec<u8> {
        let mut f = b"Rar!\x1A\x07\x01\x00".to_vec();
        f.extend_from_slice(&[0, 0, 0, 0, 3, 1, 0, 0]); // main header
        f.extend_from_slice(&[0, 0, 0, 0, 3, 5, 0, 0]); // end of archive
        f
    }

    fn make_webm() -> Vec<u8> {
        let mut f = b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm".to_vec();
        f.extend_from_slice(b"\x18\x53\x80\x67\xE4"); // Segment, 100 bytes
        f.extend(std::iter::repeat_n(0x11u8, 100));
        f
    }

    fn make_mp3() -> Vec<u8> {
        let mut f = b"ID3\x03\x00\x00\x00\x00\x00\x0A".to_vec();
        f.extend_from_slice(&[0x54; 10]); // 10-byte tag body
        for _ in 0..10 {
            // MPEG-1 Layer III, 128 kbps, 44.1 kHz: 417-byte frames.
            let mut frame = vec![0x55u8; 417];
            frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            f.extend_from_slice(&frame);
        }
        f
    }

    fn make_doc() -> Vec<u8> {
        let mut f = vec![0u8; 2048];
        f[..8].copy_from_slice(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1");
        f[30..32].copy_from_slice(&9u16.to_le_bytes()); // 512-byte sectors
        f[44..48].copy_from_slice(&1u32.to_le_bytes()); // one FAT sector
        f[48..52].copy_from_slice(&1u32.to_le_bytes()); // directory at sector 1
        for k in 0..109 {
            f[76 + k * 4..80 + k * 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        }
        f[76..80].copy_from_slice(&0u32.to_le_bytes()); // FAT at sector 0
        let fat = 512; // sector 0
        for i in 0..128 {
            let v: u32 = match i {
                0 => 0xFFFF_FFFD,
                1 | 2 => 0xFFFF_FFFE,
                _ => 0xFFFF_FFFF,
            };
            f[fat + i * 4..fat + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let dir = 1024; // sector 1
        for (slot, name) in ["Root Entry", "WordDocument"].iter().enumerate() {
            let e = dir + slot * 128;
            let units: Vec<u16> = name.encode_utf16().collect();
            for (i, u) in units.iter().enumerate() {
                f[e + i * 2..e + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            f[e + 64..e + 66].copy_from_slice(&(((units.len() + 1) * 2) as u16).to_le_bytes());
        }
        f
    }

    fn make_nef() -> Vec<u8> {
        let mut f = vec![0u8; 3000];
        f[..8].copy_from_slice(b"II*\x00\x08\x00\x00\x00");
        f[8..10].copy_from_slice(&3u16.to_le_bytes());
        let entries: [(u16, u16, u32, u32); 3] = [
            (271, 2, 6, 50),   // Make -> "NIKON\0" at 50
            (273, 4, 1, 2000), // StripOffsets
            (279, 4, 1, 1000), // StripByteCounts
        ];
        for (i, (tag, kind, n, v)) in entries.iter().enumerate() {
            let e = 10 + i * 12;
            f[e..e + 2].copy_from_slice(&tag.to_le_bytes());
            f[e + 2..e + 4].copy_from_slice(&kind.to_le_bytes());
            f[e + 4..e + 8].copy_from_slice(&n.to_le_bytes());
            f[e + 8..e + 12].copy_from_slice(&v.to_le_bytes());
        }
        f[50..56].copy_from_slice(b"NIKON\x00");
        f[2000..3000].fill(0x66);
        f
    }

    #[test]
    fn test_new_formats_get_extension_and_exact_size() {
        let files: Vec<(Vec<u8>, &str)> = vec![
            (make_7z(), "7z"),
            (make_rar5(), "rar"),
            (make_webm(), "webm"),
            (make_mp3(), "mp3"),
            (make_doc(), "doc"),
            (make_nef(), "nef"),
        ];
        let mut disk = vec![0u8; 128 * 1024];
        let mut offsets = Vec::new();
        for (i, (bytes, _)) in files.iter().enumerate() {
            let off = 4096 + i * 8192;
            disk[off..off + bytes.len()].copy_from_slice(bytes);
            offsets.push(off as u64);
        }

        let found = scan(disk);
        let expected: Vec<(u64, String, u64)> = files
            .iter()
            .zip(&offsets)
            .map(|((bytes, ext), off)| (*off, ext.to_string(), bytes.len() as u64))
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn test_ftyp_and_zip_hits_get_their_real_extension() {
        let files: Vec<(Vec<u8>, &str)> = vec![
            (make_isobmff(b"heic"), "heic"),
            (make_isobmff(b"qt  "), "mov"),
            (make_isobmff(b"M4A "), "m4a"),
            (make_isobmff(b"isom"), "mp4"),
            (make_zip(b"word/document.xml", b"<w/>"), "docx"),
            (make_zip(b"xl/workbook.xml", b"<x/>"), "xlsx"),
            (
                make_zip(b"mimetype", b"application/vnd.oasis.opendocument.text"),
                "odt",
            ),
            (make_zip(b"notes.txt", b"hello"), "zip"),
        ];
        let mut disk = vec![0u8; 64 * 1024];
        let mut off = 4096;
        for (bytes, _) in &files {
            disk[off..off + bytes.len()].copy_from_slice(bytes);
            off += 4096;
        }

        let found: Vec<String> = scan(disk).into_iter().map(|(_, ext, _)| ext).collect();
        let expected: Vec<String> = files.iter().map(|(_, e)| e.to_string()).collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn test_signature_inside_carved_file_is_not_reported() {
        // A sector-aligned PNG header inside a PDF body belongs to the PDF.
        let mut disk = vec![0u8; 64 * 1024];
        let mut pdf = make_pdf(8 * 512);
        let inner = make_png(100);
        pdf[1024..1024 + inner.len()].copy_from_slice(&inner);
        disk[4096..4096 + pdf.len()].copy_from_slice(&pdf);

        assert_eq!(
            scan(disk),
            vec![(4096, "pdf".to_string(), pdf.len() as u64)]
        );
    }

    #[test]
    fn test_parallel_scan_matches_sequential_reference() {
        // xorshift64: deterministic pseudo-random layouts without extra crates.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };

        for _ in 0..12 {
            let size = (5 * SCAN_BLOCK) as u64 + rnd(3 * 1024 * 1024) / 512 * 512 + rnd(512);
            let mut disk = vec![0u8; size as usize];
            for _ in 0..(20 + rnd(40)) {
                let file = match rnd(3) {
                    0 => make_png(rnd(300_000) as usize),
                    1 => make_pdf(rnd(200_000) as usize),
                    _ => {
                        // Noise sector that is non-zero but matches no signature.
                        vec![0x5Au8; 512]
                    }
                };
                let off = (rnd(size) / 512 * 512) as usize;
                let end = (off + file.len()).min(disk.len());
                disk[off..end].copy_from_slice(&file[..end - off]);
            }
            let expected = reference_scan(&disk);
            assert!(!expected.is_empty());
            assert_eq!(scan(disk), expected);
        }
    }
}
