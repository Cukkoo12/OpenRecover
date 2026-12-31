use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use crate::core::device::BlockDevice;
use crate::core::freespace::AllocMap;
mod extra;
#[cfg(test)]
mod frag_test_util;
mod jpeg_frag;
mod mp4_frag;
mod png_frag;

use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
    ScanOptions,
};

use jpeg_frag::JpegCarve;
use mp4_frag::Mp4Carve;
use png_frag::PngCarve;

const SCAN_BLOCK: usize = 2 * 1024 * 1024; // 2 MB aligned read chunks
const MAX_CARVE_IMAGE: u64 = 50 * 1024 * 1024;
const MAX_CARVE_DOC: u64 = 128 * 1024 * 1024;
/// Upper bound for videos and archives. Not a real limit (videos and archives
/// past 4 GB are common): their sizes are also checked against the device end.
const MAX_CARVE_VIDEO: u64 = 1 << 40;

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
        // Once: at the end of the device there is no more to read.
        if pos + 8 > buf.len() {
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
            // Cut by the end of the buffer: read again from the last 0xFF.
            let last_ff = pos - 1;
            let again = |pos: &mut usize| {
                *pos = last_ff;
                (last_ff > 0).then_some(())
            };
            if pos >= buf.len() {
                again(&mut pos)?;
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
                again(&mut pos)?;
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
        let end = pos.checked_add(atom_sz)?;
        if atom_sz < 8 || end > MAX_CARVE_VIDEO || start + end > dev.total_size() {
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
    // Never past the end of the device: a read there may come back padded.
    let max_sz = max_sz.min(dev.total_size().saturating_sub(start));
    while pos < max_sz {
        let read_len = chunk_sz.min((max_sz - pos) as usize);
        let buf = dev.read_at(start + pos, read_len).ok()?;
        if buf.len() < end_marker.len() {
            break;
        }
        if let Some(hit) = find_bytes(&buf, end_marker) {
            return Some(pos + hit as u64 + end_marker.len() as u64 + extra_after as u64);
        }
        // The last read, or one too short to move on from: a step of
        // `len - overlap` would stay put and search the same bytes forever.
        if buf.len() < read_len || buf.len() <= overlap {
            break;
        }
        pos += (buf.len() - overlap) as u64;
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

/// ZIP compression methods seen in the wild (stored, deflate, deflate64, bzip2,
/// LZMA, zstd, MP3, XZ, PPMd, AES). Anything else is not a real local header.
const ZIP_METHODS: [u16; 10] = [0, 8, 9, 12, 14, 93, 94, 95, 98, 99];

/// ZIP: walk the local file headers to the central directory, then find the
/// End Of Central Directory record that belongs to this archive.
///
/// Walking (instead of grabbing the first `PK\x05\x06`) skips over stored files
/// inside the archive, such as a ZIP saved inside a ZIP, whose own end record
/// used to cut the outer file short. Entries written with a data descriptor
/// carry no size up front; from there on the end record is searched for and
/// only accepted when its central directory ends exactly where it starts.
fn carve_zip_size(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let mut pos = 0u64;
    loop {
        let h = dev.read_at(start + pos, 30).ok()?;
        if h.len() < 30 {
            return None;
        }
        match &h[0..4] {
            b"PK\x03\x04" => {
                let flags = u16::from_le_bytes([h[6], h[7]]);
                let method = u16::from_le_bytes([h[8], h[9]]);
                let name_len = u64::from(u16::from_le_bytes([h[26], h[27]]));
                let extra_len = u64::from(u16::from_le_bytes([h[28], h[29]]));
                if !ZIP_METHODS.contains(&method) || name_len == 0 || name_len > 4096 {
                    return None;
                }
                if flags & 0x08 != 0 {
                    break; // sizes follow the data: search for the end record instead
                }
                let mut compressed = u64::from(u32::from_le_bytes(h[18..22].try_into().ok()?));
                if compressed == 0xFFFF_FFFF {
                    compressed = zip64_local_size(dev, start + pos + 30 + name_len, &h, extra_len)?;
                }
                pos = pos
                    .checked_add(30 + name_len + extra_len)?
                    .checked_add(compressed)?;
                if pos > MAX_CARVE_ARCHIVE || start + pos > dev.total_size() {
                    return None;
                }
            }
            // Central directory (or an archive with no entries): the end record follows.
            // Anything else means a size field was off; the validated search below
            // still finds this archive's own end record.
            _ => break,
        }
    }
    find_zip_end(dev, start, pos)
}

/// Compressed size from a local header's ZIP64 extra field (id 0x0001).
fn zip64_local_size(dev: &dyn BlockDevice, extra_at: u64, h: &[u8], extra_len: u64) -> Option<u64> {
    let extra = dev.read_at(extra_at, extra_len as usize).ok()?;
    let mut p = 0usize;
    while p + 4 <= extra.len() {
        let id = u16::from_le_bytes([extra[p], extra[p + 1]]);
        let len = u16::from_le_bytes([extra[p + 2], extra[p + 3]]) as usize;
        if id == 0x0001 {
            // Uncompressed size comes first when its 32-bit field is also maxed.
            let skip = if h[22..26] == [0xFF; 4] { 8 } else { 0 };
            let at = p + 4 + skip;
            if at + 8 <= p + 4 + len {
                return Some(u64::from_le_bytes(extra.get(at..at + 8)?.try_into().ok()?));
            }
            return None;
        }
        p += 4 + len;
    }
    None
}

/// Searches from `from` for this archive's End Of Central Directory record: the
/// central directory it describes must end exactly where the record starts
/// (offsets are relative to the archive's own start). Returns the archive size.
fn find_zip_end(dev: &dyn BlockDevice, start: u64, from: u64) -> Option<u64> {
    let chunk_sz = 256 * 1024usize;
    let mut pos = from;
    while pos < MAX_CARVE_ARCHIVE {
        let buf = dev.read_at(start + pos, chunk_sz).ok()?;
        if buf.len() < 22 {
            return None;
        }
        let mut at = 0usize;
        while let Some(rel) = find_bytes(&buf[at..], b"PK\x05\x06") {
            let hit = at + rel;
            let e = pos + hit as u64;
            let rec = dev.read_at(start + e, 22).ok()?;
            if rec.len() == 22 && zip_end_matches(dev, start, e, &rec) {
                let comment_len = u64::from(u16::from_le_bytes([rec[20], rec[21]]));
                return Some(e + 22 + comment_len);
            }
            at = hit + 1;
        }
        if buf.len() < chunk_sz {
            return None;
        }
        pos += (buf.len() - 24) as u64;
    }
    None
}

/// Whether the end record `rec` at archive offset `e` closes this archive.
fn zip_end_matches(dev: &dyn BlockDevice, start: u64, e: u64, rec: &[u8]) -> bool {
    let cd_size = u64::from(u32::from_le_bytes([rec[12], rec[13], rec[14], rec[15]]));
    let cd_off = u64::from(u32::from_le_bytes([rec[16], rec[17], rec[18], rec[19]]));
    if cd_size != 0xFFFF_FFFF && cd_off != 0xFFFF_FFFF {
        return cd_off.checked_add(cd_size) == Some(e);
    }
    // ZIP64: the locator just before the end record points at the ZIP64 end
    // record, which holds the real central directory size and offset.
    let Some(loc_at) = e.checked_sub(20) else {
        return false;
    };
    let Ok(loc) = dev.read_at(start + loc_at, 20) else {
        return false;
    };
    if loc.len() < 20 || &loc[0..4] != b"PK\x06\x07" {
        return false;
    }
    let z64_at = u64::from_le_bytes(loc[8..16].try_into().unwrap());
    let Ok(z64) = dev.read_at(start + z64_at, 56) else {
        return false;
    };
    if z64.len() < 56 || &z64[0..4] != b"PK\x06\x06" {
        return false;
    }
    let cd_size = u64::from_le_bytes(z64[40..48].try_into().unwrap());
    let cd_off = u64::from_le_bytes(z64[48..56].try_into().unwrap());
    cd_off.checked_add(cd_size) == Some(z64_at)
}

// ----------------------------------------------------------------------------
// Additional formats: 7z, RAR, MKV/WebM, MP3, OLE (DOC/XLS/PPT), TIFF-based RAW.
// Every function returns the exact (or structurally bounded) file size, never a
// guess, so recovered files are neither cut short nor padded with junk.
// ----------------------------------------------------------------------------

const MAX_CARVE_ARCHIVE: u64 = MAX_CARVE_VIDEO;
const MAX_CARVE_RAW: u64 = 256 * 1024 * 1024;

/// 7-Zip: the signature header stores where the trailing header ends. Both
/// headers carry a CRC, so a stale or damaged one is not taken at its word.
fn carve_7z_size(dev: &dyn BlockDevice, sec: &[u8], total: u64, start: u64) -> Option<u64> {
    /// Far more than a real trailing header needs.
    const MAX_NEXT_HEADER: u64 = 64 << 20;
    if sec.len() < 32 || !sec.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return None;
    }
    let next_off = u64::from_le_bytes(sec[12..20].try_into().ok()?);
    let next_len = u64::from_le_bytes(sec[20..28].try_into().ok()?);
    let size = 32u64.checked_add(next_off)?.checked_add(next_len)?;
    if next_len == 0
        || next_len > MAX_NEXT_HEADER
        || size > MAX_CARVE_ARCHIVE
        || start + size > total
        || crc32fast::hash(&sec[12..32]) != u32::from_le_bytes(sec[8..12].try_into().ok()?)
    {
        return None;
    }
    let next = dev.read_at(start + 32 + next_off, next_len as usize).ok()?;
    (next.len() as u64 == next_len
        && crc32fast::hash(&next) == u32::from_le_bytes(sec[28..32].try_into().ok()?))
    .then_some(size)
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
            if pos > MAX_CARVE_ARCHIVE || start + pos > dev.total_size() {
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
            if pos > MAX_CARVE_ARCHIVE || start + pos > dev.total_size() {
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
    let size = ((seg + 4 + l2) as u64).checked_add(seg_len)?;
    if size > MAX_CARVE_ARCHIVE || start + size > dev.total_size() {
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
    // More than MAX_CARVE_DOC needs is damage.
    let max_fat = (MAX_CARVE_DOC / (sector / 4 * sector) + 1) as usize;
    let fat_sectors = u32::from_le_bytes(h[44..48].try_into().ok()?).min(max_fat as u32) as usize;
    let dir_start = u32::from_le_bytes(h[48..52].try_into().ok()?);
    let sector_off = |s: u32| start + sector + u64::from(s) * sector;

    // The header lists the first 109 FAT sectors (7 MB of file); the rest are
    // in a chain of sectors, the last entry of each naming the next.
    let words = |b: &[u8]| -> Vec<u32> {
        let w = b.as_chunks::<4>().0.iter();
        w.map(|e| u32::from_le_bytes(*e)).collect()
    };
    let mut fats = words(&h[76..512]);
    let mut more = u32::from_le_bytes(h[68..72].try_into().ok()?);
    while fats.len() < fat_sectors && more < 0xFFFF_FFFA {
        let mut list = words(&dev.read_at(sector_off(more), sector as usize).ok()?);
        if list.len() < (sector / 4) as usize {
            return None;
        }
        more = list.pop()?;
        fats.extend(list);
    }

    let mut highest = u64::from(dir_start);
    for (k, &fs) in fats.iter().take(fat_sectors).enumerate() {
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

// ----------------------------------------------------------------------------
// Formats PhotoRec knows that were missing: Ogg (Vorbis / Opus / Theora), FLAC,
// PSD / PSB, ASF (WMV / WMA), FLV, ICO, MIDI and RTF. Sizes again come from the
// file's own structure, never from a guess.
// ----------------------------------------------------------------------------

fn be16(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u16::from_be_bytes(
        b.get(o..o + 2)?.try_into().ok()?,
    )))
}
fn be24(b: &[u8], o: usize) -> Option<u64> {
    let v = b.get(o..o + 3)?;
    Some((u64::from(v[0]) << 16) | (u64::from(v[1]) << 8) | u64::from(v[2]))
}
fn be32(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u32::from_be_bytes(
        b.get(o..o + 4)?.try_into().ok()?,
    )))
}
fn le16(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes(
        b.get(o..o + 2)?.try_into().ok()?,
    )))
}
fn le32(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes(
        b.get(o..o + 4)?.try_into().ok()?,
    )))
}
fn le64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Ogg: walk the pages until every logical stream that began has ended.
fn carve_ogg(dev: &dyn BlockDevice, start: u64) -> Option<(&'static str, &'static str, u64)> {
    let mut pos = 0u64;
    let mut kind = ("ogg", "OGG");
    let mut begun: Vec<u32> = Vec::new();
    let mut ended: Vec<u32> = Vec::new();
    for page in 0..4_000_000u32 {
        let h = dev.read_at(start + pos, 27 + 255).ok()?;
        if h.len() < 27 || &h[0..4] != b"OggS" || h[4] != 0 {
            return None; // stream cut off before its last page
        }
        let flags = h[5];
        let serial = u32::from_le_bytes(h[14..18].try_into().ok()?);
        let nseg = h[26] as usize;
        let body: u64 = h.get(27..27 + nseg)?.iter().map(|&b| u64::from(b)).sum();
        if page == 0 {
            if flags & 0x02 == 0 {
                return None; // must start with a beginning-of-stream page
            }
            let first = dev.read_at(start + 27 + nseg as u64, 8).ok()?;
            kind = if first.starts_with(b"OpusHead") {
                ("opus", "OPUS")
            } else if first.starts_with(b"\x80theora") {
                ("ogv", "OGV")
            } else if first.starts_with(b"\x7FFLAC") {
                ("oga", "OGA")
            } else if first.starts_with(b"\x01vorbis") {
                ("ogg", "OGG")
            } else {
                return None;
            };
        }
        if flags & 0x02 != 0 && !begun.contains(&serial) {
            begun.push(serial);
        }
        if !begun.contains(&serial) {
            return None; // page of a stream that never began: not this file
        }
        if flags & 0x04 != 0 && !ended.contains(&serial) {
            ended.push(serial);
        }
        pos += 27 + nseg as u64 + body;
        if pos > MAX_CARVE_VIDEO {
            return None;
        }
        if ended.len() == begun.len() {
            return (page >= 1).then_some((kind.0, kind.1, pos));
        }
    }
    None
}

fn crc8_flac(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |mut crc, &b| {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
        crc
    })
}

fn crc16_flac(mut crc: u16, b: u8) -> u16 {
    crc ^= u16::from(b) << 8;
    for _ in 0..8 {
        crc = if crc & 0x8000 != 0 {
            (crc << 1) ^ 0x8005
        } else {
            crc << 1
        };
    }
    crc
}

/// FLAC frame header at `h`: (header length, samples in the frame). The header
/// ends in a CRC-8, so random 0xFFF8 bytes inside audio data are rejected.
fn flac_frame_header(h: &[u8]) -> Option<(usize, u64)> {
    if h.len() < 16 || h[0] != 0xFF || h[1] & 0xFE != 0xF8 {
        return None;
    }
    let bs_code = h[2] >> 4;
    let sr_code = h[2] & 0x0F;
    if bs_code == 0 || sr_code == 15 || h[3] >> 4 >= 11 || (h[3] >> 1) & 7 == 3 || h[3] & 1 != 0 {
        return None;
    }
    // UTF-8-style coded frame / sample number.
    let lead = h[4].leading_ones() as usize;
    let n = match lead {
        0 => 1,
        2..=7 => lead,
        _ => return None,
    };
    if h[5..4 + n].iter().any(|&b| b & 0xC0 != 0x80) {
        return None;
    }
    let mut pos = 4 + n;
    let block = match bs_code {
        1 => 192,
        2..=5 => 576 << (bs_code - 2),
        6 => {
            pos += 1;
            u64::from(h[pos - 1]) + 1
        }
        7 => {
            pos += 2;
            be16(h, pos - 2)? + 1
        }
        _ => 256 << (bs_code - 8),
    };
    pos += match sr_code {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    (crc8_flac(&h[..pos]) == h[pos]).then_some((pos + 1, block))
}

/// FLAC: metadata blocks, then frames. A frame ends where the CRC-16 over it is
/// zero and the next valid frame header starts; the last frame is the one that
/// reaches the stream's total sample count. The CRC of a part of a frame can be
/// zero too, so the last one ends where nothing but the empty rest of the
/// sector follows, if there is such a place.
fn carve_flac(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let mut pos = 4u64;
    let mut total_samples = 0u64;
    let (mut min_frame, mut max_frame) = (0usize, 0u64);
    for _ in 0..128 {
        let h = dev.read_at(start + pos, 4 + 34).ok()?;
        let block_type = *h.first()? & 0x7F;
        let len = be24(&h, 1)?;
        if block_type == 127 {
            return None;
        }
        if block_type == 0 {
            if len != 34 {
                return None;
            }
            min_frame = be24(&h, 4 + 4)? as usize;
            max_frame = be24(&h, 4 + 7)?;
            total_samples = (u64::from(h.get(4 + 13)? & 0x0F) << 32) | be32(&h, 4 + 14)?;
        }
        pos += 4 + len;
        if h[0] & 0x80 != 0 {
            break;
        }
    }
    if total_samples == 0 || pos > MAX_CARVE_VIDEO {
        return None; // unknown length: no exact end to find
    }
    let window = if max_frame == 0 {
        1024 * 1024
    } else {
        max_frame as usize + 16
    };

    let mut samples = 0u64;
    loop {
        let buf = dev.read_at(start + pos, window + 512).ok()?;
        let (hlen, block) = flac_frame_header(&buf)?;
        let shortest = (hlen + 3).max(min_frame);
        samples += block;
        let last = samples >= total_samples;
        let mut crc = 0u16;
        let mut next = None;
        for i in 0..=window.min(buf.len()) {
            if i >= shortest && crc == 0 {
                let rest = &buf[i..];
                if last {
                    let sector_end = (pos + i as u64).next_multiple_of(512) - pos;
                    let slack = &rest[..rest.len().min(sector_end as usize - i)];
                    if slack.iter().all(|&b| b == 0) || slack.starts_with(b"TAG") {
                        next = Some(i);
                        break;
                    }
                    next = next.or(Some(i));
                } else if rest.first() == Some(&0xFF) && flac_frame_header(rest).is_some() {
                    next = Some(i);
                    break;
                }
            }
            if let Some(&b) = buf.get(i) {
                crc = crc16_flac(crc, b);
            }
        }
        pos += next? as u64;
        if pos > MAX_CARVE_VIDEO {
            return None;
        }
        if last {
            return Some(pos);
        }
    }
}

/// Photoshop PSD (v1) / PSB (v2): header + four length-prefixed sections; the
/// image data size follows from its compression (raw or RLE).
fn carve_psd(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
) -> Option<(&'static str, &'static str, u64)> {
    let h = dev.read_at(start, 26).ok()?;
    if h.len() < 26 || &h[0..4] != b"8BPS" || h[6..12].iter().any(|&b| b != 0) {
        return None;
    }
    let version = be16(&h, 4)?;
    let channels = be16(&h, 12)?;
    let height = be32(&h, 14)?;
    let width = be32(&h, 18)?;
    let depth = be16(&h, 22)?;
    let max_side = if version == 1 { 30_000 } else { 300_000 };
    if !(1..=2).contains(&version)
        || !(1..=56).contains(&channels)
        || !(1..=max_side).contains(&height)
        || !(1..=max_side).contains(&width)
        || ![1, 8, 16, 32].contains(&depth)
        || be16(&h, 24)? > 9
    {
        return None;
    }
    let mut pos = 26u64;
    for _ in 0..2 {
        // color mode data, image resources
        pos += 4 + be32(&dev.read_at(start + pos, 4).ok()?, 0)?;
    }
    let lm = dev.read_at(start + pos, 8).ok()?;
    pos += if version == 1 {
        4 + be32(&lm, 0)?
    } else {
        8 + u64::from_be_bytes(lm.get(0..8)?.try_into().ok()?)
    };
    let compression = be16(&dev.read_at(start + pos, 2).ok()?, 0)?;
    pos += 2;
    let rows = channels * height;
    match compression {
        0 => pos += rows * (width * depth).div_ceil(8),
        1 => {
            let count_size = if version == 1 { 2 } else { 4 };
            let table_len = rows * count_size;
            if table_len > 64 * 1024 * 1024 {
                return None;
            }
            let table = dev.read_at(start + pos, table_len as usize).ok()?;
            if table.len() as u64 != table_len {
                return None;
            }
            let data: u64 = table
                .chunks_exact(count_size as usize)
                .map(|c| {
                    if count_size == 2 {
                        be16(c, 0).unwrap_or(0)
                    } else {
                        be32(c, 0).unwrap_or(0)
                    }
                })
                .sum();
            pos += table_len + data;
        }
        _ => return None, // ZIP-compressed image data: no stored length
    }
    let ext = if version == 1 { "psd" } else { "psb" };
    (pos <= MAX_CARVE_ARCHIVE && start + pos <= total).then_some((ext, "PSD", pos))
}

const ASF_HEADER: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const ASF_FILE_PROPERTIES: [u8; 16] = [
    0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65,
];
const ASF_VIDEO_MEDIA: [u8; 16] = [
    0xC0, 0xEF, 0x19, 0xBC, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B,
];

/// ASF (WMV / WMA): the File Properties object stores the total file size.
fn carve_asf(
    dev: &dyn BlockDevice,
    start: u64,
    total: u64,
) -> Option<(&'static str, &'static str, u64)> {
    let h = dev.read_at(start, 30).ok()?;
    let header_size = le64(&h, 16)?;
    if !h.starts_with(&ASF_HEADER) || !(30..=4 * 1024 * 1024).contains(&header_size) {
        return None;
    }
    let header = dev.read_at(start, header_size as usize).ok()?;
    let mut off = 30usize;
    let mut file_size = None;
    while off + 24 <= header.len() {
        let obj_size = le64(&header, off + 16)? as usize;
        if obj_size < 24 {
            return None;
        }
        if header[off..off + 16] == ASF_FILE_PROPERTIES {
            file_size = le64(&header, off + 40);
        }
        off += obj_size;
    }
    let size = file_size?;
    if size <= header_size || size > MAX_CARVE_VIDEO || start + size > total {
        return None;
    }
    if find_bytes(&header, &ASF_VIDEO_MEDIA).is_some() {
        Some(("wmv", "WMV", size))
    } else {
        Some(("wma", "WMA", size))
    }
}

/// Flash video: walk the tags; every tag is followed by its own size, which
/// confirms the walk is still inside the file.
fn carve_flv(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let h = dev.read_at(start, 13).ok()?;
    if h.len() < 13 || h[3] != 1 || h[4] & !0x05 != 0 || be32(&h, 5)? != 9 || be32(&h, 9)? != 0 {
        return None;
    }
    let mut pos = 13u64;
    let mut tags = 0u32;
    loop {
        let t = dev.read_at(start + pos, 11).ok()?;
        if t.len() < 11 || ![8, 9, 18].contains(&(t[0] & 0x1F)) || be24(&t, 8)? != 0 {
            break;
        }
        let data = be24(&t, 1)?;
        let prev = dev.read_at(start + pos + 11 + data, 4).ok()?;
        if be32(&prev, 0)? != 11 + data {
            break;
        }
        pos += 11 + data + 4;
        tags += 1;
        if pos > MAX_CARVE_VIDEO {
            return None;
        }
    }
    (tags >= 2).then_some(pos)
}

/// Windows icon: a directory of images; the file ends after the furthest one.
fn carve_ico(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let h = dev.read_at(start, 6 + 16 * 64).ok()?;
    let count = le16(&h, 4)? as usize;
    if !(1..=64).contains(&count) || h.len() < 6 + 16 * count {
        return None;
    }
    let dir_end = (6 + 16 * count) as u64;
    let mut end = dir_end;
    for i in 0..count {
        let e = &h[6 + 16 * i..6 + 16 * (i + 1)];
        let planes = le16(e, 4)?;
        let bpp = le16(e, 6)?;
        let size = le32(e, 8)?;
        let offset = le32(e, 12)?;
        if e[3] != 0
            || planes > 1
            || ![0, 1, 4, 8, 16, 24, 32].contains(&bpp)
            || size == 0
            || size > 4 * 1024 * 1024
            || offset < dir_end
            || offset > 16 * 1024 * 1024
        {
            return None;
        }
        // Each image is a PNG or a BMP without its file header.
        let img = dev.read_at(start + offset, 8).ok()?;
        if !img.starts_with(b"\x89PNG\r\n\x1a\n") && le32(&img, 0)? != 40 {
            return None;
        }
        end = end.max(offset + size);
    }
    (end <= MAX_CARVE_IMAGE).then_some(end)
}

/// Standard MIDI file: header chunk + the number of track chunks it announces.
fn carve_midi(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let h = dev.read_at(start, 14).ok()?;
    if h.len() < 14 || be32(&h, 4)? != 6 || be16(&h, 8)? > 2 {
        return None;
    }
    let tracks = be16(&h, 10)?;
    if tracks == 0 {
        return None;
    }
    let mut pos = 14u64;
    for _ in 0..tracks {
        let t = dev.read_at(start + pos, 8).ok()?;
        if t.len() < 8 || &t[0..4] != b"MTrk" {
            return None;
        }
        pos += 8 + be32(&t, 4)?;
        if pos > MAX_CARVE_DOC {
            return None;
        }
    }
    Some(pos)
}

/// RTF: the document is one brace group; it ends where the nesting returns to
/// zero. RTF is 7-bit text, so a NUL byte means this is not (or no longer) RTF.
fn carve_rtf(dev: &dyn BlockDevice, start: u64) -> Option<u64> {
    let mut depth = 0u64;
    let mut escaped = false;
    let mut pos = 0u64;
    while pos < MAX_CARVE_DOC {
        let buf = dev.read_at(start + pos, 256 * 1024).ok()?;
        if buf.is_empty() {
            return None;
        }
        for (i, &b) in buf.iter().enumerate() {
            if escaped {
                escaped = false;
                continue;
            }
            match b {
                0 => return None,
                b'\\' => escaped = true,
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(pos + i as u64 + 1);
                    }
                }
                _ => {}
            }
        }
        pos += buf.len() as u64;
    }
    None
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

/// Where a fragmented file continues: its first `first_len` bytes are at the hit
/// offset, the rest in the pieces `rest` as `(offset, length)`, in order.
#[derive(Clone, Debug)]
pub(crate) struct Frag {
    pub(crate) first_len: u64,
    pub(crate) rest: Vec<(u64, u64)>,
}

impl Frag {
    /// A file in two pieces: `size - first_len` bytes at `second_off`.
    pub(crate) fn two(first_len: u64, second_off: u64, size: u64) -> Self {
        Self {
            first_len,
            rest: vec![(second_off, size - first_len)],
        }
    }
}

/// A signature hit found by a worker: offset, extension, folder label, carved
/// size (both fragments when fragmented) and the second fragment, if any.
pub(crate) type Hit = (u64, &'static str, &'static str, u64, Option<Frag>);

/// A deep scan's progress, for resuming it later: every byte before
/// `next_offset` has been searched, and `hits` are the (already filtered)
/// signature hits that start there. Hits are kept raw, not as entries, so a
/// file that runs across `next_offset` still hides the hits nested in its
/// unsearched part when the scan continues.
#[derive(Clone, Debug, Default)]
pub(crate) struct CarveState {
    pub(crate) next_offset: u64,
    pub(crate) hits: Vec<Hit>,
}

/// Blocks finished so far, in any order, reduced to the contiguous prefix of
/// the device that is completely searched.
struct Tracker {
    next: u64,
    done: std::collections::BTreeMap<u64, u64>,
    hits: Vec<Hit>,
}

impl Tracker {
    fn finish(&mut self, off: u64, len: u64) {
        self.done.insert(off, len);
        while let Some(len) = self.done.remove(&self.next) {
            self.next += len;
        }
    }

    /// The state that is safe to resume from right now.
    fn snapshot(&self, step: usize) -> CarveState {
        let next = self.next;
        let hits = self.hits.iter().filter(|h| h.0 < next).cloned().collect();
        CarveState {
            next_offset: next,
            hits: select_hits(hits, step, &|h| h.4.is_some() || !size_from_header(h.1)),
        }
    }
}

fn lock_tracker(t: &Mutex<Tracker>) -> std::sync::MutexGuard<'_, Tracker> {
    t.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Called with the state to save, on a timer while the scan runs and once more
/// when it stops early.
pub(crate) type SaveState<'a> = (std::time::Duration, &'a mut dyn FnMut(&CarveState));

/// Cluster size the carver assumes at `off`: the volume's own when the
/// allocation map knows it, else 4096.
fn assumed_cluster(alloc: Option<&AllocMap>, off: u64) -> u64 {
    alloc
        .and_then(|m| m.cluster_size_at(off))
        .filter(|c| (512..=(4 << 20)).contains(c))
        .unwrap_or(4096)
}

/// Checks a single sector start for a known file signature and, if found, works out
/// the carved size. `sec` holds the bytes from `abs_off` onward (at least 64 bytes).
fn detect_at(
    dev: &dyn BlockDevice,
    sec: &[u8],
    abs_off: u64,
    total: u64,
    allow: &dyn Fn(&str) -> bool,
    alloc: Option<&AllocMap>,
    frag: &mut Option<Frag>,
) -> Option<(&'static str, &'static str, u64)> {
    let hit = detect_kind(dev, sec, abs_off, total, allow, alloc, frag)?;
    // Containers (ZIP, OLE, ...) are only classified after sizing them.
    allow(hit.0).then_some(hit)
}

/// Signature check + sizing. `allow(ext)` skips the sizing work for file kinds
/// the user did not ask for (a deep scan limited to, say, photos).
fn detect_kind(
    dev: &dyn BlockDevice,
    sec: &[u8],
    abs_off: u64,
    total: u64,
    allow: &dyn Fn(&str) -> bool,
    alloc: Option<&AllocMap>,
    frag: &mut Option<Frag>,
) -> Option<(&'static str, &'static str, u64)> {
    if sec.starts_with(b"\xFF\xD8\xFF") {
        if !allow("jpg") {
            return None;
        }
        match jpeg_frag::carve_jpeg(dev, abs_off, total, assumed_cluster(alloc, abs_off), alloc) {
            JpegCarve::Whole(size) => Some(("jpg", "JPG", size)),
            JpegCarve::Fragmented {
                first_len,
                rest,
                size,
            } => {
                *frag = Some(Frag { first_len, rest });
                Some(("jpg", "JPG", size))
            }
            JpegCarve::Unknown => carve_jpeg_size(dev, abs_off).map(|s| ("jpg", "JPG", s)),
        }
    } else if sec.starts_with(b"\x89PNG\r\n\x1a\n") {
        if !allow("png") {
            return None;
        }
        match png_frag::carve_png(dev, abs_off, total, assumed_cluster(alloc, abs_off), alloc) {
            PngCarve::Whole(size) => Some(("png", "PNG", size)),
            PngCarve::Fragmented {
                first_len,
                second_off,
                size,
            } => {
                *frag = Some(Frag::two(first_len, second_off, size));
                Some(("png", "PNG", size))
            }
            PngCarve::Unknown => carve_png_size(dev, abs_off).map(|s| ("png", "PNG", s)),
        }
    } else if sec.starts_with(b"GIF87a") || sec.starts_with(b"GIF89a") {
        if !allow("gif") {
            return None;
        }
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
        if !allow(ext) {
            return None;
        }
        // Only video containers have the sample tables the reassembly relies on.
        let video = matches!(ext, "mp4" | "mov" | "3gp");
        let sized = if video {
            mp4_frag::carve_mp4(dev, abs_off, total, assumed_cluster(alloc, abs_off), alloc)
        } else {
            Mp4Carve::Unknown
        };
        match sized {
            Mp4Carve::Fragmented {
                first_len,
                second_off,
                size,
            } => {
                *frag = Some(Frag::two(first_len, second_off, size));
                Some((ext, folder, size))
            }
            Mp4Carve::Unknown => carve_mp4_size(dev, abs_off).map(|s| (ext, folder, s)),
        }
    } else if sec.starts_with(b"%PDF-") {
        if !allow("pdf") {
            return None;
        }
        carve_marker_end(dev, abs_off, b"%%EOF", 0, MAX_CARVE_DOC)
            .map(|s| ("pdf", "PDF", s + pdf_eol_len(dev, abs_off + s)))
    } else if sec.starts_with(b"PK\x03\x04") {
        if !allow("zip") && !allow("docx") {
            return None;
        }
        carve_zip_size(dev, abs_off).map(|s| {
            let (ext, folder) = classify_zip(dev, abs_off, s);
            (ext, folder, s)
        })
    } else if sec.starts_with(b"SQLite format 3\0") {
        carve_sqlite_size(sec, total, abs_off).map(|s| ("sqlite", "SQLite", s))
    } else if sec.starts_with(b"7z\xBC\xAF\x27\x1C") {
        carve_7z_size(dev, sec, total, abs_off).map(|s| ("7z", "7Z", s))
    } else if sec.starts_with(b"Rar!\x1A\x07") {
        if !allow("rar") {
            return None;
        }
        carve_rar_size(dev, abs_off).map(|s| ("rar", "RAR", s))
    } else if sec.starts_with(b"\x1A\x45\xDF\xA3") {
        if !allow("mkv") {
            return None;
        }
        carve_mkv_size(dev, abs_off)
    } else if sec.starts_with(b"ID3") {
        if !allow("mp3") {
            return None;
        }
        carve_mp3_size(dev, abs_off).map(|s| ("mp3", "MP3", s))
    } else if sec.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        if !allow("doc") {
            return None;
        }
        carve_ole(dev, abs_off)
    } else if sec.starts_with(b"II*\x00") || sec.starts_with(b"MM\x00*") {
        if !allow("cr2") {
            return None;
        }
        carve_tiff_raw(dev, sec, abs_off)
    } else if sec.starts_with(b"OggS") {
        if !allow("ogg") {
            return None;
        }
        carve_ogg(dev, abs_off)
    } else if sec.starts_with(b"fLaC") {
        if !allow("flac") {
            return None;
        }
        carve_flac(dev, abs_off).map(|s| ("flac", "FLAC", s))
    } else if sec.starts_with(b"8BPS") {
        if !allow("psd") {
            return None;
        }
        carve_psd(dev, abs_off, total)
    } else if sec.starts_with(&ASF_HEADER) {
        if !allow("wmv") {
            return None;
        }
        carve_asf(dev, abs_off, total)
    } else if sec.starts_with(b"FLV\x01") {
        if !allow("flv") {
            return None;
        }
        carve_flv(dev, abs_off).map(|s| ("flv", "FLV", s))
    } else if sec.starts_with(b"\x00\x00\x01\x00") {
        if !allow("ico") {
            return None;
        }
        carve_ico(dev, abs_off).map(|s| ("ico", "ICO", s))
    } else if sec.starts_with(b"MThd") {
        if !allow("mid") {
            return None;
        }
        carve_midi(dev, abs_off).map(|s| ("mid", "MIDI", s))
    } else if sec.starts_with(b"{\\rtf1") {
        if !allow("rtf") {
            return None;
        }
        carve_rtf(dev, abs_off).map(|s| ("rtf", "RTF", s))
    } else if sec.starts_with(b"MZ") {
        if !allow("exe") {
            return None;
        }
        extra::pe(dev, abs_off, total)
    } else if sec.starts_with(b"vhdxfile") {
        if !allow("vhdx") {
            return None;
        }
        extra::vhdx(dev, abs_off, total)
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
    allow: &dyn Fn(&str) -> bool,
    alloc: Option<&AllocMap>,
    hits: &mut Vec<Hit>,
    hit_count: &AtomicUsize,
) {
    let mut in_buf = 0usize;
    while in_buf + 64 <= buf.len() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let sec = &buf[in_buf..];
        let abs_off = block_off + in_buf as u64;
        if !is_sector_zero(&sec[..sec.len().min(step)])
            && !alloc.is_some_and(|m| m.is_used(abs_off))
        {
            let mut frag = None;
            let found = detect_at(dev, sec, abs_off, total, allow, alloc, &mut frag)
                .map(|hit| (abs_off, hit))
                // An ISO is known by what is 32 KB into it.
                .or_else(|| extra::iso(sec, abs_off, total).filter(|_| allow("iso")))
                // Text has no signature: tried when nothing else claims the sector.
                .or_else(|| {
                    let read;
                    let before = match in_buf.checked_sub(512) {
                        Some(p) => Some(&buf[p..in_buf]),
                        // The first sector of a block: what precedes it is
                        // only read when the sector could be text at all.
                        None if abs_off >= 512 && sec.first().is_some_and(|&b| b >= 9) => {
                            read = dev.read_at(abs_off - 512, 512).ok();
                            read.as_deref()
                        }
                        None => None,
                    };
                    extra::text(dev, sec, before, abs_off, allow).map(|hit| (abs_off, hit))
                });
            if let Some((start, (ext, folder, size))) = found {
                hits.push((start, ext, folder, size, frag));
                hit_count.fetch_add(1, Ordering::Relaxed);
            }
        }
        in_buf += step;
    }
}

/// How far a hit's content vouches for the size taken for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Extent {
    /// The content was followed to the end: what lies inside belongs to it.
    Confirmed,
    /// The size is only what a header field says. A stale header left over
    /// reused space can claim far more than it owns.
    Claimed,
    /// The content shows the file is not (all) there.
    Broken,
}

/// Kinds whose size is read from a header rather than found in the content.
fn size_from_header(ext: &str) -> bool {
    matches!(
        ext,
        "mp4"
            | "mov"
            | "3gp"
            | "m4a"
            | "heic"
            | "avif"
            | "cr3"
            | "avi"
            | "wav"
            | "webp"
            | "sqlite"
            | "bmp"
            | "psd"
            | "wmv"
            | "exe"
            | "dll"
            | "iso"
            | "vhdx"
    )
}

/// Kinds told by their text alone, which is weak evidence of a separate file.
fn is_text_kind(ext: &str) -> bool {
    matches!(
        ext,
        "txt" | "csv" | "html" | "xml" | "svg" | "json" | "c" | "php" | "sh" | "py"
    )
}

/// Checks the content of `hit`; reads from the device for MP4-like and AVI files.
fn extent_of(dev: &dyn BlockDevice, hit: &Hit) -> Extent {
    let (off, ext, _, size, ref frag) = *hit;
    // A reassembled file was checked piece by piece while it was put together.
    if frag.is_some() || !size_from_header(ext) {
        return Extent::Confirmed;
    }
    match ext {
        "mp4" | "mov" | "3gp" | "m4a" | "cr3" => mp4_frag::extent(dev, off, size),
        "avi" => avi_extent(dev, off, size),
        "iso" => extra::iso_extent(dev, off),
        _ => Extent::Claimed,
    }
}

/// An AVI is confirmed when the entries of its index are where they say.
fn avi_extent(dev: &dyn BlockDevice, start: u64, size: u64) -> Extent {
    let read4 = |at: u64| -> Option<[u8; 4]> { dev.read_at(at, 4).ok()?.get(..4)?.try_into().ok() };
    let mut pos = 12u64;
    let (mut movi, mut index) = (None, None);
    for _ in 0..64 {
        if pos + 8 > size {
            break;
        }
        let Some((id, len)) = read4(start + pos).zip(read4(start + pos + 4)) else {
            break;
        };
        let len = u64::from(u32::from_le_bytes(len));
        if !id.iter().all(|&c| (0x20..=0x7E).contains(&c)) || pos + 8 + len > size {
            return Extent::Broken;
        }
        if &id == b"LIST" && read4(start + pos + 8) == Some(*b"movi") {
            movi = Some(pos + 8);
        }
        if &id == b"idx1" {
            index = Some((pos + 8, len));
        }
        pos += 8 + len + (len & 1);
    }
    // Large OpenDML files have no `idx1`: nothing to check them against.
    let (Some(movi), Some((at, len))) = (movi, index) else {
        return Extent::Claimed;
    };
    let count = len / 16;
    if count == 0 {
        return Extent::Claimed;
    }
    let entry = |i: u64| -> Option<([u8; 4], u64, u32)> {
        let e = dev.read_at(start + at + i * 16, 16).ok()?;
        Some((
            e.get(0..4)?.try_into().ok()?,
            u64::from(u32::from_le_bytes(e.get(8..12)?.try_into().ok()?)),
            u32::from_le_bytes(e.get(12..16)?.try_into().ok()?),
        ))
    };
    let Some((id, off, _)) = entry(0) else {
        return Extent::Broken;
    };
    // Offsets count from the `movi` tag, or (some writers) from the file start.
    let base = if read4(start + movi + off) == Some(id) {
        movi
    } else {
        0
    };
    let checks = count.min(32);
    let good = (0..checks)
        .filter(|&j| {
            entry(j * (count - 1) / checks.max(2).saturating_sub(1)).is_some_and(
                |(id, off, len)| {
                    read4(start + base + off) == Some(id)
                        && read4(start + base + off + 4) == Some(len.to_le_bytes())
                },
            )
        })
        .count() as u64;
    if good * 10 >= checks * 9 {
        Extent::Confirmed
    } else {
        Extent::Broken
    }
}

/// Keeps hits in disk order and drops any that start inside a file already carved
/// (e.g. EXIF thumbnails inside a JPEG), matching a front-to-back sequential scan.
/// `covers` says whether a file's content backs up its size; when it does not,
/// files found inside are kept. It is only asked when there is something inside.
fn select_hits(mut hits: Vec<Hit>, step: usize, covers: &dyn Fn(&Hit) -> bool) -> Vec<Hit> {
    hits.sort_unstable_by_key(|h| h.0);
    let step = step as u64;
    let mut next_allowed = 0u64;
    // Second fragments of kept files: nothing starts inside them.
    let mut second_parts: Vec<(u64, u64)> = Vec::new();
    let mut kept = Vec::with_capacity(hits.len());
    let mut pending = hits.iter().cloned().peekable();
    while let Some(h) = pending.next() {
        second_parts.retain(|&(_, end)| end > h.0);
        // A resumed scan can meet the same file twice (an ISO is noticed 32 KB
        // after it starts).
        let again = kept.last().is_some_and(|k: &Hit| k.0 == h.0 && k.1 == h.1);
        if again || h.0 < next_allowed || second_parts.iter().any(|&(s, e)| (s..e).contains(&h.0)) {
            continue;
        }
        // A fragmented file only occupies its first fragment up to the gap.
        let first = h.4.as_ref().map_or(h.3, |f| f.first_len);
        let mut advance = first.div_ceil(step).max(1) * step;
        let something_inside = pending.peek().is_some_and(|n| n.0 < h.0 + advance);
        if something_inside && !covers(&h) {
            advance = step;
        }
        next_allowed = h.0 + advance;
        if let Some(f) = &h.4 {
            second_parts.extend(f.rest.iter().map(|&(off, len)| (off, off + len)));
        }
        kept.push(h);
    }
    kept
}

/// Part number (1, 2, ...) of a RAR that is one volume of a multi-volume
/// (split) archive, or `None` for a normal archive or an unknown number.
fn rar_volume_part(dev: &dyn BlockDevice, start: u64) -> Option<u32> {
    let h = dev.read_at(start, 64).ok()?;
    if h.starts_with(b"Rar! ") {
        // RAR5 main archive header: flag 0x01 = volume, 0x02 = number present
        // (absent in the first volume, numbers count from 0).
        let mut p = 8 + 4; // signature, header CRC32
        rar_vint(&h, &mut p)?; // header size
        if rar_vint(&h, &mut p)? != 1 {
            return None;
        }
        let header_flags = rar_vint(&h, &mut p)?;
        if header_flags & 0x01 != 0 {
            rar_vint(&h, &mut p)?; // extra area size
        }
        let archive_flags = rar_vint(&h, &mut p)?;
        if archive_flags & 0x01 == 0 {
            return None;
        }
        let number = if archive_flags & 0x02 != 0 {
            rar_vint(&h, &mut p)?
        } else {
            0
        };
        return u32::try_from(number).ok()?.checked_add(1);
    }
    if !h.starts_with(b"Rar! ") || h.get(9) != Some(&0x73) {
        return None;
    }
    // RAR 2.9-4.x: main header flags 0x0001 = volume, 0x0100 = first volume; the
    // number of the others is in the end-of-archive block (flag 0x0008).
    let flags = u16::from_le_bytes([h[10], h[11]]);
    if flags & 0x0001 == 0 {
        return None;
    }
    if flags & 0x0100 != 0 {
        return Some(1);
    }
    let mut pos = 7u64;
    for _ in 0..1_000_000 {
        let b = dev.read_at(start + pos, 13).ok()?;
        if b.len() < 7 {
            return None;
        }
        let kind = b[2];
        let bflags = u16::from_le_bytes([b[3], b[4]]);
        let head_size = u64::from(u16::from_le_bytes([b[5], b[6]]));
        if kind == 0x7B {
            if bflags & 0x0008 == 0 {
                return None;
            }
            let at = if bflags & 0x0002 != 0 { 11 } else { 7 };
            let number = u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]);
            return u32::from(number).checked_add(1);
        }
        if head_size < 7 {
            return None;
        }
        let add_size = if bflags & 0x8000 != 0 && b.len() >= 11 {
            u64::from(u32::from_le_bytes(b[7..11].try_into().ok()?))
        } else {
            0
        };
        pos += head_size + add_size;
    }
    None
}

/// `carved_000042` + `.part2.rar`: split RAR volumes keep their part number so
/// they can be renamed to one set name (`backup.part1.rar`, ...) and extracted.
pub(crate) fn carved_name(seq: usize, tail: &str) -> String {
    format!("carved_{:06}{}", seq, tail)
}

/// Gives the volumes of one split RAR the same base name, so WinRAR / 7-Zip
/// can open the set without renaming: `carved_000004.part1.rar` followed on
/// disk by `carved_000005.part2.rar` becomes `carved_000004.part2.rar`.
/// Entries must be in disk order (as carved); a part that doesn't continue the
/// previous set keeps its own number.
pub(crate) fn name_rar_sets(entries: &mut [RecoveredEntry]) {
    let part_of = |name: &str| -> Option<(usize, u32)> {
        let rest = name.strip_prefix("carved_")?;
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let seq = rest[..digits].parse().ok()?;
        let part = rest[digits..]
            .strip_prefix(".part")?
            .strip_suffix(".rar")?
            .parse()
            .ok()?;
        Some((seq, part))
    };
    // (base number of the current set, last part number seen in it)
    let mut set: Option<(usize, u32)> = None;
    for e in entries.iter_mut() {
        let Some((seq, part)) = part_of(e.name()) else {
            continue;
        };
        set = match set {
            Some((base, last)) if part == last + 1 => {
                let name = carved_name(base, &format!(".part{}.rar", part));
                let folder = e.folder_path().to_string();
                e.rel_path = format!("{}/{}", folder, name);
                Some((base, part))
            }
            _ if part == 1 => Some((seq, 1)),
            _ => None,
        };
    }
}

/// The part of a carved name after its number, e.g. `.jpg` or `.part2.rar`.
pub(crate) fn carved_tail(name: &str) -> &str {
    name.strip_prefix("carved_")
        .map(|rest| rest.trim_start_matches(|c: char| c.is_ascii_digit()))
        .unwrap_or(name)
}

fn hit_to_entry(
    seq: usize,
    (abs_off, ext, folder, size, frag): Hit,
    part: Option<u32>,
) -> RecoveredEntry {
    let name = match part {
        Some(n) => carved_name(seq, &format!(".part{}.{}", n, ext)),
        None => carved_name(seq, &format!(".{}", ext)),
    };
    RecoveredEntry {
        id: 1_000_000_000u64 + (seq as u64 - 1),
        rel_path: format!("_DeepCarve/{}/{}", folder, name),
        ext: ext.to_string(),
        size,
        modified_unix: 0,
        fs_kind: FileSystemKind::RawCarved,
        health: FileHealth::Intact,
        category: FileCategory::from_ext(ext),
        source: EntrySource::Carved(abs_off),
        payload: FilePayload::Extents {
            runs: match frag {
                Some(f) => std::iter::once((Some(abs_off), f.first_len))
                    .chain(f.rest.iter().map(|&(off, len)| (Some(off), len)))
                    .collect(),
                None => vec![(Some(abs_off), size)],
            },
            unit_bytes: 1,
            file_size: size,
            compressed: false,
            compression_unit_bytes: 0,
        },
    }
}

/// Number of signature-scanning workers. One extra thread does the sequential reads.
fn carve_workers() -> usize {
    crate::core::worker_threads(7)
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
    scan_carve_with(dev, &ScanOptions::default(), cancel, progress_cb)
}

/// [`scan_carve`] that only looks for the file categories `opts` allows.
pub fn scan_carve_with(
    dev: &Arc<dyn BlockDevice>,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_carve_masked(dev, opts, None, cancel, progress_cb)
}

/// [`scan_carve_with`] that, given an allocation map, only looks for files
/// starting in free space and skips reading areas that are entirely in use.
pub fn scan_carve_masked(
    dev: &Arc<dyn BlockDevice>,
    opts: &ScanOptions,
    alloc: Option<&AllocMap>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_carve_resumable(dev, opts, alloc, cancel, progress_cb, None, None)
}

/// [`scan_carve_masked`] that can continue from a [`CarveState`] saved by an
/// earlier run and hands its own state to `save` while it goes (and when it is
/// cancelled or hits a read error), so the result is the same as an
/// uninterrupted scan however often it was stopped.
pub(crate) fn scan_carve_resumable(
    dev: &Arc<dyn BlockDevice>,
    opts: &ScanOptions,
    alloc: Option<&AllocMap>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
    resume: Option<CarveState>,
    mut save: Option<SaveState<'_>>,
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let allow = |ext: &str| opts.carves_ext(ext);
    let allow: &(dyn Fn(&str) -> bool + Sync) = &allow;
    let total = dev.total_size();
    let step = dev.sector_size().max(512) as usize;
    let workers = carve_workers();

    // A saved state past the end (the device shrank) does not belong to it.
    let resume = resume.filter(|r| r.next_offset <= total);
    let start = resume.as_ref().map_or(0, |r| r.next_offset);
    let scanned = AtomicU64::new(start);
    let hit_count = AtomicUsize::new(resume.as_ref().map_or(0, |r| r.hits.len()));
    let tracker = Mutex::new(Tracker {
        next: start,
        done: Default::default(),
        hits: resume.map(|r| r.hits).unwrap_or_default(),
    });
    let read_error: Mutex<Option<io::Error>> = Mutex::new(None);
    // Bounded queue caps memory at roughly (2 * workers + 1) blocks in flight.
    let (block_tx, block_rx) = mpsc::sync_channel::<(u64, Vec<u8>)>(workers);
    let block_rx = Mutex::new(block_rx);
    let dev_ref: &dyn BlockDevice = dev.as_ref();

    std::thread::scope(|s| {
        let read_error = &read_error;
        let scanned_ref = &scanned;
        let tracker_ref = &tracker;
        // Several readers take the blocks in turn; on a solid-state drive one
        // reader cannot keep the workers busy.
        let readers = if workers < 3 {
            1
        } else {
            dev_ref.parallel_readers() as u64
        };
        for reader in 0..readers {
            let block_tx = block_tx.clone();
            s.spawn(move || {
                crate::core::background_priority();
                let mut offset = start + reader * SCAN_BLOCK as u64;
                while offset < total && !cancel.load(Ordering::Relaxed) {
                    let read_len = SCAN_BLOCK.min((total - offset) as usize);
                    // A block holding only live files has nothing to find: skip the read.
                    if alloc.is_some_and(|m| m.all_used(offset, read_len as u64)) {
                        scanned_ref.fetch_add(read_len as u64, Ordering::Relaxed);
                        lock_tracker(tracker_ref).finish(offset, read_len as u64);
                        offset += readers * SCAN_BLOCK as u64;
                        continue;
                    }
                    match dev_ref.read_at(offset, read_len) {
                        Ok(buf) if !buf.is_empty() => {
                            if block_tx.send((offset, buf)).is_err() {
                                break;
                            }
                            offset += readers * SCAN_BLOCK as u64;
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
        }
        drop(block_tx);

        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let (block_rx, scanned, hit_count) = (&block_rx, &scanned, &hit_count);
                let tracker = &tracker;
                s.spawn(move || {
                    crate::core::background_priority();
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
                                allow,
                                alloc,
                                &mut block_hits,
                                hit_count,
                            )
                        }))
                        .is_ok();
                        {
                            let mut t = lock_tracker(tracker);
                            if ok {
                                t.hits.append(&mut block_hits);
                            }
                            // A block cut short by cancelling is searched again on resume.
                            if !cancel.load(Ordering::Relaxed) {
                                t.finish(off, buf.len() as u64);
                            }
                        }
                        scanned.fetch_add(buf.len() as u64, Ordering::Relaxed);
                    }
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
        // Saving takes time: never spend more than ~5% of the scan on it.
        let mut saved_at = start;
        let mut last_save = std::time::Instant::now();
        let mut wait = save.as_ref().map_or_else(Default::default, |s| s.0);
        while !handles.iter().all(|h| h.is_finished()) {
            report(progress_cb);
            if let Some((every, f)) = save.as_mut() {
                if last_save.elapsed() >= wait {
                    let snap = lock_tracker(&tracker).snapshot(step);
                    if snap.next_offset > saved_at {
                        let t0 = std::time::Instant::now();
                        f(&snap);
                        saved_at = snap.next_offset;
                        wait = (*every).max(t0.elapsed() * 20);
                    }
                    last_save = std::time::Instant::now();
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        report(progress_cb);
        for h in handles {
            let _ = h.join();
        }
        let stopped = cancel.load(Ordering::Relaxed)
            || read_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some();
        if let (true, Some((_, f))) = (stopped, save.as_mut()) {
            let snap = lock_tracker(&tracker).snapshot(step);
            if snap.next_offset > saved_at {
                f(&snap);
            }
        }
    });

    if let Some(e) = read_error
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(e);
    }
    let hits = select_hits(
        std::mem::take(&mut lock_tracker(&tracker).hits),
        step,
        &|h| extent_of(dev.as_ref(), h) == Extent::Confirmed,
    );
    let mut entries = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let part = (h.1 == "rar")
                .then(|| rar_volume_part(dev.as_ref(), h.0))
                .flatten();
            let mut entry = hit_to_entry(i + 1, h.clone(), part);
            // Another file starting inside an unconfirmed one contradicts its size.
            let extent = extent_of(dev.as_ref(), h);
            // Programs and disk images really do hold other files, and text
            // turns up inside many formats: neither speaks against the size.
            let holds_others = !matches!(h.1, "exe" | "dll" | "iso" | "vhdx")
                && hits[i + 1..]
                    .iter()
                    .take_while(|n| n.0 < h.0 + h.3)
                    .any(|n| !is_text_kind(n.1));
            if extent == Extent::Broken || (extent == Extent::Claimed && holds_others) {
                entry.health = FileHealth::PartialOrCorrupted;
            }
            entry
        })
        .collect::<Vec<_>>();
    name_rar_sets(&mut entries);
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
            assert_eq!(e.name(), format!("carved_{:06}.{}", i + 1, e.ext));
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
            if let Some((ext, _, size)) = detect_at(
                &dev,
                &disk[off..],
                off as u64,
                total,
                &|_| true,
                None,
                &mut None,
            ) {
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

    /// Valid single-entry ZIP whose first (stored) entry is `entry`.
    fn make_zip(entry: &[u8], data: &[u8]) -> Vec<u8> {
        build_zip(&[(std::str::from_utf8(entry).unwrap(), data)], false)
    }

    fn make_7z() -> Vec<u8> {
        let mut f = b"7z\xBC\xAF\x27\x1C\x00\x04".to_vec();
        let mut start = Vec::new();
        start.extend_from_slice(&100u64.to_le_bytes()); // next header offset
        start.extend_from_slice(&20u64.to_le_bytes()); // next header size
        start.extend_from_slice(&crc32fast::hash(&[0x37; 20]).to_le_bytes());
        f.extend_from_slice(&crc32fast::hash(&start).to_le_bytes());
        f.extend_from_slice(&start);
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
    fn a_stale_header_does_not_hide_the_files_over_it() {
        // Headers left over from deleted files, their space reused by photos.
        // Each claims far more than it still owns (v0.2.1 hid every PNG here).
        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&24u32.to_be_bytes());
        mp4.extend_from_slice(b"ftypisom");
        mp4.extend_from_slice(&[0u8; 12]);
        mp4.extend_from_slice(&(40_000u32).to_be_bytes());
        mp4.extend_from_slice(b"mdat");
        let mut avi = b"RIFF".to_vec();
        avi.extend_from_slice(&40_000u32.to_le_bytes());
        avi.extend_from_slice(b"AVI ");
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&40_000u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        let mut db = vec![0u8; 100];
        db[..16].copy_from_slice(b"SQLite format 3\0");
        db[16..18].copy_from_slice(&4096u16.to_be_bytes());
        db[28..32].copy_from_slice(&10u32.to_be_bytes());
        // The next header CRC does not match: the archive's end was overwritten.
        let mut sevenz = make_7z();
        let last = sevenz.len() - 1;
        sevenz[last] ^= 0xFF;

        for (name, header) in [
            ("mp4", mp4),
            ("avi", avi),
            ("wav", wav),
            ("sqlite", db),
            ("7z", sevenz),
        ] {
            let mut disk = vec![0u8; 128 * 1024];
            disk[4096..4096 + header.len()].copy_from_slice(&header);
            let photo = make_png(100);
            for slot in 0..4 {
                let off = 8192 + slot * 4096;
                disk[off..off + photo.len()].copy_from_slice(&photo);
            }
            let found = scan(disk);
            let photos = found.iter().filter(|f| f.1 == "png").count();
            assert_eq!(photos, 4, "behind a stale {name} header: {found:?}");
        }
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

    /// Places each file at its own sector-aligned slot and returns the disk and
    /// the expected (offset, ext, size) list.
    fn disk_with(files: &[(&str, Vec<u8>)]) -> (Vec<u8>, Vec<(u64, String, u64)>) {
        let mut disk = vec![0u8; 512];
        let mut expected = Vec::new();
        for (ext, bytes) in files {
            let off = disk.len();
            disk.extend_from_slice(bytes);
            disk.resize((disk.len() + 1023) / 512 * 512 + 512, 0);
            expected.push((off as u64, ext.to_string(), bytes.len() as u64));
        }
        disk.resize(disk.len() + 4096, 0);
        (disk, expected)
    }

    fn ogg_page(flags: u8, serial: u32, body: &[u8]) -> Vec<u8> {
        let mut p = b"OggS\x00".to_vec();
        p.push(flags);
        p.extend_from_slice(&[0u8; 8]); // granule
        p.extend_from_slice(&serial.to_le_bytes());
        p.extend_from_slice(&[0u8; 8]); // sequence + CRC
        let mut segs = Vec::new();
        let mut left = body.len();
        while left >= 255 {
            segs.push(255u8);
            left -= 255;
        }
        segs.push(left as u8);
        p.push(segs.len() as u8);
        p.extend_from_slice(&segs);
        p.extend_from_slice(body);
        p
    }

    #[test]
    fn jpeg_markers_cut_by_a_read_are_followed() {
        // The first read is 1024 bytes: segments that end shortly before its
        // end put the next marker, after fill bytes, across it.
        for fill in 1..12 {
            for len in 990..1024usize {
                let mut f = vec![0xFF, 0xD8, 0xFF, 0xE0];
                f.extend_from_slice(&((len - 4) as u16).to_be_bytes());
                f.resize(len, 7);
                f.extend(std::iter::repeat_n(0xFF, fill));
                f.extend_from_slice(&[0xDB, 0, 4, 1, 2, 0xFF, 0xDA, 0, 4, 1, 2]);
                f.extend_from_slice(&[5; 40]);
                f.extend_from_slice(&[0xFF, 0xD9]);
                let size = f.len() as u64;
                // Also as the very last bytes of the device.
                assert_eq!(carve_jpeg_size(&MemDev(f.clone()), 0), Some(size), "{len}");
                f.resize(4096, 0);
                assert_eq!(carve_jpeg_size(&MemDev(f), 0), Some(size), "{len}");
            }
        }
    }

    #[test]
    fn a_jpeg_cut_off_by_the_end_of_the_device_ends_the_search() {
        let mut f = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        f.resize(20, 1);
        for tail in [
            &[][..],
            &[0xFF],
            &[0xFF, 0xDB],
            &[0xFF, 0xFF, 0xFF],
            &[0xFF, 0xDB, 0, 9],
        ] {
            let cut = [&f[..], tail].concat();
            assert_eq!(carve_jpeg_size(&MemDev(cut), 0), None, "{tail:?}");
        }
    }

    #[test]
    fn office_files_with_more_fat_sectors_than_the_header_lists_are_whole() {
        // 120 FAT sectors: 109 in the header, 11 in a sector of their own.
        let fats = 120usize;
        let last = fats * 128 - 5; // the last sector in use
        let mut f = vec![0u8; (last + 2) * 512];
        f[..2048].copy_from_slice(&make_doc());
        let mut put = |at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(44, fats as u32);
        put(68, 200); // first sector of the list
        put(72, 1);
        let fat_sector = |k: usize| if k == 0 { 0 } else { 300 + k };
        for k in 0..fats {
            let at = match k {
                0..109 => 76 + k * 4,
                _ => 201 * 512 + (k - 109) * 4,
            };
            put(at, fat_sector(k) as u32);
            for i in 0..128 {
                let used = k * 128 + i <= last;
                let v = if used { 0xFFFF_FFFE } else { 0xFFFF_FFFF };
                put((fat_sector(k) + 1) * 512 + i * 4, v);
            }
        }
        for i in 11..128 {
            put(201 * 512 + i * 4, u32::MAX - 1);
        }
        let size = f.len() as u64;
        f.extend([9; 4096]);
        assert_eq!(carve_ole(&MemDev(f), 0).map(|r| r.2), Some(size));
    }

    #[test]
    fn a_zero_crc_inside_the_last_flac_frame_is_not_its_end() {
        let flac = flac_file();
        let start = flac.len() - 68; // the last frame
        let mut f = flac[..start + 30].to_vec();
        // Two bytes that make the CRC zero in the middle of the frame.
        let crc = f[start..].iter().fold(0u16, |c, &b| crc16_flac(c, b));
        f.extend_from_slice(&crc.to_be_bytes());
        f.extend((1..60u8).map(|i| i.wrapping_mul(13)));
        let crc = f[start..].iter().fold(0u16, |c, &b| crc16_flac(c, b));
        f.extend_from_slice(&crc.to_be_bytes());
        let size = f.len() as u64;
        assert_eq!(carve_flac(&MemDev(f.clone()), 0), Some(size));
        f.resize(4096, 0);
        assert_eq!(carve_flac(&MemDev(f.clone()), 0), Some(size));
        // Behind another file's leftovers the first place is all there is.
        f[size as usize..].fill(3);
        assert!(carve_flac(&MemDev(f), 0).is_some());
        // Cut off inside the header.
        for n in 4..flac.len().min(60) {
            carve_flac(&MemDev(flac[..n].to_vec()), 0);
        }
    }

    fn flac_file() -> Vec<u8> {
        let mut f = b"fLaC".to_vec();
        f.extend_from_slice(&[0x80, 0, 0, 34]); // last block: STREAMINFO
        let mut si = [0u8; 34];
        si[0..2].copy_from_slice(&192u16.to_be_bytes());
        si[2..4].copy_from_slice(&192u16.to_be_bytes());
        si[14..18].copy_from_slice(&384u32.to_be_bytes()); // 2 frames x 192 samples
        f.extend_from_slice(&si);
        for n in 0..2u8 {
            let mut frame = vec![0xFF, 0xF8, 0x10, 0x00, n];
            frame.push(crc8_flac(&frame));
            frame.extend((0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(n)));
            let crc = frame.iter().fold(0u16, |c, &b| crc16_flac(c, b));
            frame.extend_from_slice(&crc.to_be_bytes());
            f.extend_from_slice(&frame);
        }
        f
    }

    fn psd_file() -> Vec<u8> {
        let mut f = b"8BPS".to_vec();
        f.extend_from_slice(&1u16.to_be_bytes());
        f.extend_from_slice(&[0u8; 6]);
        f.extend_from_slice(&1u16.to_be_bytes()); // channels
        f.extend_from_slice(&2u32.to_be_bytes()); // height
        f.extend_from_slice(&4u32.to_be_bytes()); // width
        f.extend_from_slice(&8u16.to_be_bytes()); // depth
        f.extend_from_slice(&1u16.to_be_bytes()); // grayscale
        f.extend_from_slice(&0u32.to_be_bytes()); // color mode data
        f.extend_from_slice(&4u32.to_be_bytes()); // image resources
        f.extend_from_slice(b"8BIM");
        f.extend_from_slice(&0u32.to_be_bytes()); // layers
        f.extend_from_slice(&0u16.to_be_bytes()); // raw image data
        f.extend_from_slice(&[0x55; 8]);
        f
    }

    fn asf_file() -> Vec<u8> {
        let total = 300u64;
        let mut f = ASF_HEADER.to_vec();
        f.extend_from_slice(&(30u64 + 104).to_le_bytes());
        f.extend_from_slice(&1u32.to_le_bytes());
        f.extend_from_slice(&[1, 2]);
        let mut props = ASF_FILE_PROPERTIES.to_vec();
        props.extend_from_slice(&104u64.to_le_bytes());
        props.extend_from_slice(&[0u8; 16]); // file id
        props.extend_from_slice(&total.to_le_bytes());
        props.resize(104, 0);
        f.extend_from_slice(&props);
        f.resize(total as usize, 0x11);
        f
    }

    fn flv_file() -> Vec<u8> {
        let mut f = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        for (kind, len) in [(18u8, 10u32), (9, 5)] {
            f.push(kind);
            f.extend_from_slice(&len.to_be_bytes()[1..]);
            f.extend_from_slice(&[0u8; 7]); // timestamp + stream id
            f.extend(std::iter::repeat_n(0x42, len as usize));
            f.extend_from_slice(&(11 + len).to_be_bytes());
        }
        f
    }

    fn ico_file() -> Vec<u8> {
        let mut f = vec![0, 0, 1, 0, 1, 0];
        f.extend_from_slice(&[16, 16, 0, 0]);
        f.extend_from_slice(&1u16.to_le_bytes()); // planes
        f.extend_from_slice(&32u16.to_le_bytes()); // bpp
        f.extend_from_slice(&100u32.to_le_bytes()); // size
        f.extend_from_slice(&22u32.to_le_bytes()); // offset
        f.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
        f.resize(122, 0x33);
        f
    }

    #[test]
    fn photorec_style_formats_are_carved_with_exact_sizes() {
        let mut ogg = ogg_page(
            0x02,
            7,
            b"OpusHead\x01\x02\x38\x01\x80\xBB\x00\x00\x00\x00\x00",
        );
        ogg.extend(ogg_page(0x00, 7, &[0x21; 300]));
        ogg.extend(ogg_page(0x04, 7, &[0x22; 40]));
        let midi =
            b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x00\x60MTrk\x00\x00\x00\x04\x00\xFF\x2F\x00"
                .to_vec();
        let rtf = br"{\rtf1\ansi {\b bold} literal \{ brace \} and \\ backslash}".to_vec();

        let (disk, expected) = disk_with(&[
            ("opus", ogg),
            ("flac", flac_file()),
            ("psd", psd_file()),
            ("wma", asf_file()),
            ("flv", flv_file()),
            ("ico", ico_file()),
            ("mid", midi),
            ("rtf", rtf),
        ]);
        assert_eq!(scan(disk), expected);
    }

    #[test]
    fn deep_scan_can_be_limited_to_some_categories() {
        let pdf = make_pdf(100);
        let png = make_png(100);
        let (disk, expected) = disk_with(&[("pdf", pdf), ("png", png)]);
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let opts = ScanOptions {
            carve_categories: Some(vec![FileCategory::Images]),
            ..Default::default()
        };
        let (entries, _) =
            scan_carve_with(&dev, &opts, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].ext, "png");
        assert_eq!(entries[0].size, expected[1].2);
    }

    /// Builds a real ZIP of stored files: local headers, central directory and
    /// end record. `descriptor` writes sizes after the data (bit 3), like
    /// streaming zippers do.
    fn build_zip(files: &[(&str, &[u8])], descriptor: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in files {
            let offset = out.len() as u32;
            let size = data.len() as u32;
            let flags: u16 = if descriptor { 8 } else { 0 };
            let header_size = if descriptor { 0 } else { size };
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&[0u8; 2 + 4 + 4]); // method, time/date, crc
            out.extend_from_slice(&header_size.to_le_bytes());
            out.extend_from_slice(&header_size.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            if descriptor {
                out.extend_from_slice(b"PK\x07\x08\x00\x00\x00\x00");
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(&size.to_le_bytes());
            }
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&flags.to_le_bytes());
            cd.extend_from_slice(&[0u8; 2 + 4 + 4]);
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0u8; 2 + 2 + 2 + 2 + 4]);
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00");
        let n = (files.len() as u16).to_le_bytes();
        out.extend_from_slice(&n);
        out.extend_from_slice(&n);
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn zip_size_on_disk(zip: &[u8]) -> Option<u64> {
        let mut disk = zip.to_vec();
        disk.extend_from_slice(&[0xAB; 4096]); // unrelated data after the archive
        carve_zip_size(&MemDev(disk), 0)
    }

    #[test]
    fn zip_inside_zip_does_not_cut_the_outer_archive_short() {
        // Regression: the inner archive's end record was taken as the outer one's.
        let inner = build_zip(&[("a.txt", b"hello")], false);
        for descriptor in [false, true] {
            let outer = build_zip(&[("inner.zip", &inner), ("b.txt", b"world")], descriptor);
            assert_eq!(
                zip_size_on_disk(&outer),
                Some(outer.len() as u64),
                "data descriptor: {}",
                descriptor
            );
        }
    }

    #[test]
    fn zip_larger_than_128_mb_is_carved() {
        // Regression: the end record was only searched for in the first 128 MB.
        let big = vec![0x5Au8; 130 * 1024 * 1024];
        let zip = build_zip(&[("video.mp4", &big), ("notes.txt", b"hi")], false);
        assert_eq!(zip_size_on_disk(&zip), Some(zip.len() as u64));
    }

    /// RAR5 volume: main header with the volume flag (and number when not the
    /// first), then an end-of-archive block saying more volumes follow.
    fn rar5_volume(number: Option<u8>) -> Vec<u8> {
        let mut f = b"Rar!\x1A\x07\x01\x00".to_vec();
        let main: Vec<u8> = match number {
            Some(n) => vec![1, 0, 0x03, n],
            None => vec![1, 0, 0x01],
        };
        f.extend_from_slice(&[0, 0, 0, 0, main.len() as u8]);
        f.extend_from_slice(&main);
        f.extend_from_slice(&[0, 0, 0, 0, 3, 5, 0, 1]);
        f
    }

    #[test]
    fn end_marker_search_stops_at_its_limit() {
        // A limit that leaves fewer bytes than the read overlap after the
        // first read used to loop forever on those last bytes (a GIF with no
        // trailer within 50 MB did this in a real scan).
        let dev = MemDev(vec![0x11; 300 * 1024]);
        let overlap = 2 + 16;
        for limit in [
            256 * 1024 - overlap as u64 + 5,
            256 * 1024 + 3,
            300 * 1024,
            1 << 30,
        ] {
            assert_eq!(carve_marker_end(&dev, 0, b"\x00;", 0, limit), None);
        }
        let mut data = vec![0x11; 300 * 1024];
        data[280_000..280_002].copy_from_slice(b"\x00;");
        let dev = MemDev(data);
        assert_eq!(
            carve_marker_end(&dev, 0, b"\x00;", 0, 1 << 30),
            Some(280_002)
        );
    }

    #[test]
    fn split_rar_volumes_share_one_name() {
        // Two sets back to back, a stray part 3 with no part 2 before it, and
        // a PNG in between that must keep its own number.
        let mut disk = vec![0u8; 64 * 1024];
        let first = rar5_volume(None);
        let second = rar5_volume(Some(1));
        let third = rar5_volume(Some(2));
        let png = make_png(10);
        for (at, data) in [
            (4096, &first),
            (8192, &second),
            (12288, &third),
            (16384, &png),
            (20480, &first),
            (24576, &second),
            (32768, &third),
        ] {
            disk[at..at + data.len()].copy_from_slice(data);
        }
        // Break the second set: its part 2 becomes a PNG, so part 3 is stray.
        disk[24576..24576 + second.len()].fill(0);
        disk[24576..24576 + png.len()].copy_from_slice(&png);
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let (entries, _) = scan_carve(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name()).collect();
        assert_eq!(
            names,
            [
                "carved_000001.part1.rar",
                "carved_000001.part2.rar",
                "carved_000001.part3.rar",
                "carved_000004.png",
                "carved_000005.part1.rar",
                "carved_000006.png",
                "carved_000007.part3.rar",
            ]
        );
        assert_eq!(entries[0].size, first.len() as u64);
        assert_eq!(entries[1].size, second.len() as u64);
        assert_eq!(carved_tail(entries[1].name()), ".part2.rar");
    }

    /// Large virtual device: `head` at offset 0, zeros everywhere else.
    struct SparseDev {
        head: Vec<u8>,
        size: u64,
    }
    impl BlockDevice for SparseDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let end = (offset + len as u64).min(self.size);
            if offset >= end {
                return Ok(Vec::new());
            }
            Ok((offset..end)
                .map(|o| self.head.get(o as usize).copied().unwrap_or(0))
                .collect())
        }
        fn total_size(&self) -> u64 {
            self.size
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    #[test]
    fn video_larger_than_4_gb_is_carved_whole() {
        // Regression: a 5 GB `mdat` passed the old 4 GB cap only by being dropped,
        // which cut camera videos down to their header.
        let mdat = 5u64 << 30;
        let mut head = Vec::new();
        head.extend_from_slice(&24u32.to_be_bytes());
        head.extend_from_slice(b"ftypisom");
        head.extend_from_slice(&[0u8; 12]);
        head.extend_from_slice(&1u32.to_be_bytes()); // 64-bit size follows
        head.extend_from_slice(b"mdat");
        head.extend_from_slice(&mdat.to_be_bytes());
        let dev = SparseDev {
            head,
            size: 6 << 30,
        };
        assert_eq!(carve_mp4_size(&dev, 0), Some(24 + mdat));
        // A size that runs past the device end is rejected, not trusted.
        let small = SparseDev {
            head: dev.head.clone(),
            size: 1 << 30,
        };
        assert_eq!(carve_mp4_size(&small, 0), None);
    }
}
