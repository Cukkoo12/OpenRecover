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
const MAX_CARVE_VIDEO: u64 = 512 * 1024 * 1024;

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

fn carve_marker_end(dev: &dyn BlockDevice, start: u64, end_marker: &[u8], extra_after: usize, max_sz: u64) -> Option<u64> {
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
    let head = dev.read_at(start, PEEK.min(size) as usize).unwrap_or_default();

    // OpenDocument / EPUB: the first entry is an uncompressed "mimetype" file.
    if head.len() > 38 && &head[30..38] == b"mimetype" {
        let body = &head[38..head.len().min(38 + 80)];
        let kinds: [(&[u8], (&'static str, &'static str)); 4] = [
            (b"application/vnd.oasis.opendocument.text", ("odt", "ODT")),
            (b"application/vnd.oasis.opendocument.spreadsheet", ("ods", "ODS")),
            (b"application/vnd.oasis.opendocument.presentation", ("odp", "ODP")),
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
    let has = |needle: &[u8]| {
        find_bytes(&head, needle).is_some() || find_bytes(&tail, needle).is_some()
    };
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
        carve_marker_end(dev, abs_off, b"%%EOF", 2, MAX_CARVE_DOC).map(|s| ("pdf", "PDF", s))
    } else if sec.starts_with(b"PK\x03\x04") {
        carve_zip_size(dev, abs_off).map(|s| {
            let (ext, folder) = classify_zip(dev, abs_off, s);
            (ext, folder, s)
        })
    } else if sec.starts_with(b"SQLite format 3\0") {
        carve_sqlite_size(sec, total, abs_off).map(|s| ("sqlite", "SQLite", s))
    } else {
        None
    }
}

/// Scans every sector start of one block read from `block_off` and records each hit.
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
                        *read_error.lock().unwrap() = Some(e);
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
                        let msg = block_rx.lock().unwrap().recv();
                        let Ok((off, buf)) = msg else { break };
                        scan_block(dev_ref, off, &buf, step, total, cancel, &mut local, hit_count);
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

    if let Some(e) = read_error.into_inner().unwrap() {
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
        jpg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x0A, b'E', b'x', 0xFF, 0xD8, 0xFF, 0xD9, 0x00, 0x00]);
        // SOS segment length 4 + entropy payload + stuffed FF 00 + real EOI FF D9
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x01, 0x02, 0x11, 0xFF, 0x00, 0x22, 0xFF, 0xD9]);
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
        assert_eq!(crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1024).unwrap(), png);
        assert_eq!(entries[1].ext, "jpg");
        assert_eq!(entries[1].size, jpg.len() as u64);
        assert_eq!(crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[1], 1024).unwrap(), jpg);
        assert_eq!(entries[2].ext, "pdf");
        assert_eq!(entries[2].size, pdf.len() as u64);
        assert_eq!(crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[2], 1024).unwrap(), pdf);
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

    #[test]
    fn test_ftyp_and_zip_hits_get_their_real_extension() {
        let files: Vec<(Vec<u8>, &str)> = vec![
            (make_isobmff(b"heic"), "heic"),
            (make_isobmff(b"qt  "), "mov"),
            (make_isobmff(b"M4A "), "m4a"),
            (make_isobmff(b"isom"), "mp4"),
            (make_zip(b"word/document.xml", b"<w/>"), "docx"),
            (make_zip(b"xl/workbook.xml", b"<x/>"), "xlsx"),
            (make_zip(b"mimetype", b"application/vnd.oasis.opendocument.text"), "odt"),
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

        assert_eq!(scan(disk), vec![(4096, "pdf".to_string(), pdf.len() as u64)]);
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
