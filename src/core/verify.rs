//! Checks on recovered files: a SHA-256 for the report, and a structural test
//! that opens the file the way a viewer would (decode the photo, unpack every
//! ZIP entry and check its CRC, follow the PDF cross-reference, walk the MP4
//! boxes). A file can be written in full and still be garbage when its old
//! clusters were reused; this tells the two apart.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::core::stitch;

// ================================== SHA-256 ==================================

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256 (FIPS 180-4).
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total: 0,
        }
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self::default()
    }

    fn block(h: &mut [u32; 8], b: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, c) in b.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*c);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut bb, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & bb) ^ (a & c) ^ (bb & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = bb;
            bb = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, bb, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let n = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + n].copy_from_slice(&data[..n]);
            self.buf_len += n;
            data = &data[n..];
            if self.buf_len < 64 {
                return;
            }
            let b = self.buf;
            Self::block(&mut self.h, &b);
            self.buf_len = 0;
        }
        let (blocks, rest) = data.as_chunks::<64>();
        for b in blocks {
            Self::block(&mut self.h, b);
        }
        self.buf[..rest.len()].copy_from_slice(rest);
        self.buf_len = rest.len();
    }

    /// The digest.
    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (o, w) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.h) {
            *o = w.to_be_bytes();
        }
        out
    }

    /// Lower-case hex digest.
    pub fn finish_hex(self) -> String {
        self.finish().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The digest of `data`.
    pub fn digest(data: &[u8]) -> [u8; 32] {
        let mut h = Self::new();
        h.update(data);
        h.finish()
    }
}

// =============================== File checks ===============================

/// Result of [`verify_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The file opened and every check passed.
    Ok,
    /// The file is damaged; the reason is for the report.
    Bad(String),
    /// No check for this type (or it is encrypted).
    Unchecked,
}

fn bad<T>(why: impl Into<String>) -> Result<T, String> {
    Err(why.into())
}

/// Whether [`verify_file`] has a check for this extension.
pub fn can_verify(ext: &str) -> bool {
    matches!(
        ext,
        "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "bmp"
            | "webp"
            | "pdf"
            | "zip"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "apk"
            | "jar"
            | "mp4"
            | "mov"
            | "m4a"
            | "m4v"
            | "3gp"
            | "7z"
    )
}

/// Fully decodes a picture; `Err` with the reason when it doesn't decode.
/// Supplied by the GUI, which links image decoders anyway. Without it photos
/// get structural checks only, which keeps the CLI small.
pub type ImageDecoder = fn(&Path) -> Result<(), String>;

/// Opens the file at `path` as type `ext` and checks that it is whole.
pub fn verify_file(path: &Path, ext: &str) -> Verdict {
    verify_file_with(path, ext, None)
}

/// [`verify_file`] that also fully decodes photos with `decoder`.
pub fn verify_file_with(path: &Path, ext: &str, decoder: Option<ImageDecoder>) -> Verdict {
    let res = match ext {
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" => check_image(path, ext, decoder),
        "pdf" => check_pdf(path),
        "zip" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "epub" | "apk" | "jar" => {
            check_zip(path)
        }
        "mp4" | "mov" | "m4a" | "m4v" | "3gp" => check_isobmff(path),
        "7z" => check_7z(path),
        _ => return Verdict::Unchecked,
    };
    match res {
        Ok(true) => Verdict::Ok,
        Ok(false) => Verdict::Unchecked,
        Err(why) => Verdict::Bad(why),
    }
}

fn io_err(e: io::Error) -> String {
    format!("read error: {}", e)
}

fn read_tail(f: &mut File, len: u64, n: u64) -> Result<Vec<u8>, String> {
    let n = n.min(len);
    f.seek(SeekFrom::Start(len - n)).map_err(io_err)?;
    let mut buf = vec![0u8; n as usize];
    f.read_exact(&mut buf).map_err(io_err)?;
    Ok(buf)
}

fn read_at(f: &mut File, off: u64, n: usize) -> Result<Vec<u8>, String> {
    f.seek(SeekFrom::Start(off)).map_err(io_err)?;
    let mut buf = vec![0u8; n];
    f.read_exact(&mut buf)
        .map_err(|_| format!("truncated (needs data at offset {})", off))?;
    Ok(buf)
}

fn check_image(path: &Path, ext: &str, decoder: Option<ImageDecoder>) -> Result<bool, String> {
    let mut f = File::open(path).map_err(io_err)?;
    let len = f.metadata().map_err(io_err)?.len();
    let head = read_at(&mut f, 0, len.min(16) as usize)?;
    match ext {
        "jpg" | "jpeg" => {
            if !head.starts_with(&[0xFF, 0xD8, 0xFF]) {
                return bad("not a JPEG (no start marker)");
            }
            // Decoders fill a cut-off JPEG with grey instead of failing: look
            // for the end marker (a few cameras add trailing data after it).
            let tail = read_tail(&mut f, len, 256 * 1024)?;
            if !tail.windows(2).any(|w| w == [0xFF, 0xD9]) {
                return bad("JPEG has no end marker (cut off)");
            }
        }
        "png" => check_png_chunks(&mut f, len)?,
        "gif" => {
            if !(head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a")) {
                return bad("not a GIF");
            }
            let tail = read_tail(&mut f, len, 64)?;
            if tail.iter().rev().find(|&&b| b != 0) != Some(&0x3B) {
                return bad("GIF has no trailer (cut off)");
            }
        }
        "bmp" => {
            if head.len() < 6 || &head[..2] != b"BM" {
                return bad("not a BMP");
            }
            let declared = le32(&head, 2);
            if declared > len {
                return bad("BMP is shorter than its header says (cut off)");
            }
        }
        "webp" => {
            if head.len() < 12 || &head[..4] != b"RIFF" || &head[8..12] != b"WEBP" {
                return bad("not a WebP");
            }
            if le32(&head, 4) + 8 > len {
                return bad("WebP is shorter than its header says (cut off)");
            }
        }
        _ => {}
    }
    if let Some(decode) = decoder {
        decode(path).map_err(|e| format!("image does not decode: {}", e))?;
    }
    Ok(true)
}

/// Walks every PNG chunk and checks its CRC, up to `IEND`: a reused cluster
/// in the middle of the file breaks a CRC even when the size still matches.
fn check_png_chunks(f: &mut File, len: u64) -> Result<(), String> {
    let sig = read_at(f, 0, len.min(8) as usize)?;
    if sig != b"\x89PNG\r\n\x1a\n" {
        return bad("not a PNG");
    }
    let mut pos = 8u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if pos + 12 > len {
            return bad("PNG has no IEND chunk (cut off)");
        }
        let h = read_at(f, pos, 8)?;
        let size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let kind = [h[4], h[5], h[6], h[7]];
        if !kind.iter().all(u8::is_ascii_alphabetic) || pos + 12 + size > len {
            return bad(format!("damaged PNG chunk at offset {}", pos));
        }
        let mut crc = crc32fast::Hasher::new();
        crc.update(&kind);
        let mut left = size;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            f.read_exact(&mut buf[..n]).map_err(io_err)?;
            crc.update(&buf[..n]);
            left -= n as u64;
        }
        let mut stored = [0u8; 4];
        f.read_exact(&mut stored).map_err(io_err)?;
        if crc.finalize() != u32::from_be_bytes(stored) {
            return bad(format!(
                "PNG chunk '{}' CRC mismatch (damaged)",
                String::from_utf8_lossy(&kind)
            ));
        }
        if &kind == b"IEND" {
            return Ok(());
        }
        pos += 12 + size;
    }
}

fn find_last(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn check_pdf(path: &Path) -> Result<bool, String> {
    let mut f = File::open(path).map_err(io_err)?;
    let len = f.metadata().map_err(io_err)?.len();
    let head = read_at(&mut f, 0, len.min(1024) as usize)?;
    if !head.windows(5).any(|w| w == b"%PDF-") {
        return bad("no %PDF header");
    }
    let tail = read_tail(&mut f, len, 4096)?;
    if find_last(&tail, b"%%EOF").is_none() {
        return bad("no %%EOF (cut off)");
    }
    let Some(sx) = find_last(&tail, b"startxref") else {
        return bad("no startxref");
    };
    let digits: String = tail[sx + 9..]
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| b.is_ascii_digit())
        .map(|&b| b as char)
        .collect();
    let Ok(xref) = digits.parse::<u64>() else {
        return bad("unreadable startxref");
    };
    if xref >= len {
        return bad("cross-reference table is past the end (cut off)");
    }
    let at = read_at(&mut f, xref, (len - xref).min(32) as usize)?;
    // Either a classic "xref" table or a cross-reference stream "12 0 obj".
    let txt: String = at.iter().map(|&b| b as char).collect();
    let txt = txt.trim_start();
    let is_obj = {
        let mut parts = txt.split_ascii_whitespace();
        parts
            .next()
            .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()))
            && parts
                .next()
                .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()))
            && parts.next().is_some_and(|p| p.starts_with("obj"))
    };
    if txt.starts_with("xref") || is_obj {
        Ok(true)
    } else {
        bad("cross-reference table not where the file says (damaged)")
    }
}

fn le16(b: &[u8], o: usize) -> u64 {
    u16::from_le_bytes([b[o], b[o + 1]]) as u64
}
fn le32(b: &[u8], o: usize) -> u64 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Opens every ZIP entry: stored and deflated ones are unpacked and their CRC
/// checked, other methods are only bounds-checked. Encrypted entries are skipped.
fn check_zip(path: &Path) -> Result<bool, String> {
    let mut f = File::open(path).map_err(io_err)?;
    let len = f.metadata().map_err(io_err)?.len();
    let tail = read_tail(&mut f, len, 65_557)?;
    let Some(e) = find_last(&tail, b"PK\x05\x06") else {
        return bad("no ZIP end record (cut off)");
    };
    if e + 22 > tail.len() {
        return bad("ZIP end record cut off");
    }
    let eocd_abs = len - tail.len() as u64 + e as u64;
    let mut count = le16(&tail, e + 10);
    let mut cd_size = le32(&tail, e + 12);
    let mut cd_off = le32(&tail, e + 16);
    if count == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF {
        // ZIP64: the locator sits right before the end record.
        if eocd_abs < 20 {
            return bad("ZIP64 locator missing");
        }
        let loc = read_at(&mut f, eocd_abs - 20, 20)?;
        if &loc[..4] != b"PK\x06\x07" {
            return bad("ZIP64 locator missing");
        }
        let rec = read_at(&mut f, le64(&loc, 8), 56)?;
        if &rec[..4] != b"PK\x06\x06" {
            return bad("ZIP64 end record missing");
        }
        count = le64(&rec, 32);
        cd_size = le64(&rec, 40);
        cd_off = le64(&rec, 48);
    }
    if cd_off.saturating_add(cd_size) > len || cd_size > 512 << 20 {
        return bad("central directory is past the end (cut off)");
    }
    let cd = read_at(&mut f, cd_off, cd_size as usize)?;

    let mut p = 0usize;
    let mut checked_any = false;
    for _ in 0..count {
        if p + 46 > cd.len() || &cd[p..p + 4] != b"PK\x01\x02" {
            return bad("central directory damaged");
        }
        let flags = le16(&cd, p + 8);
        let method = le16(&cd, p + 10);
        let crc = le32(&cd, p + 16) as u32;
        let mut csize = le32(&cd, p + 20);
        let mut usize_ = le32(&cd, p + 24);
        let (nlen, xlen, clen) = (
            le16(&cd, p + 28) as usize,
            le16(&cd, p + 30) as usize,
            le16(&cd, p + 32) as usize,
        );
        let mut local = le32(&cd, p + 42);
        if p + 46 + nlen + xlen > cd.len() {
            return bad("central directory damaged");
        }
        let name = String::from_utf8_lossy(&cd[p + 46..p + 46 + nlen]).to_string();
        // ZIP64 extra field: the 0xFFFFFFFF values follow in this order.
        let extra = &cd[p + 46 + nlen..p + 46 + nlen + xlen];
        let mut x = 0;
        while x + 4 <= extra.len() {
            let (id, sz) = (le16(extra, x), le16(extra, x + 2) as usize);
            if id == 1 {
                let mut q = x + 4;
                for v in [&mut usize_, &mut csize, &mut local] {
                    if *v == 0xFFFF_FFFF && q + 8 <= (x + 4 + sz).min(extra.len()) {
                        *v = le64(extra, q);
                        q += 8;
                    }
                }
            }
            x += 4 + sz;
        }
        p += 46 + nlen + xlen + clen;

        let lh = read_at(&mut f, local, 30)?;
        if &lh[..4] != b"PK\x03\x04" {
            return bad(format!("{}: local header missing (damaged)", name));
        }
        let data = local + 30 + le16(&lh, 26) + le16(&lh, 28);
        if data.saturating_add(csize) > len {
            return bad(format!("{}: data is past the end (cut off)", name));
        }
        if flags & 1 != 0 || !matches!(method, 0 | 8) {
            continue; // encrypted or a method we can't unpack: bounds only
        }
        f.seek(SeekFrom::Start(data)).map_err(io_err)?;
        let raw = (&mut f).take(csize);
        let mut hasher = crc32fast::Hasher::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        let mut reader: Box<dyn Read> = if method == 8 {
            Box::new(flate2::read::DeflateDecoder::new(raw))
        } else {
            Box::new(raw)
        };
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|_| format!("{}: does not unpack (damaged)", name))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total += n as u64;
        }
        if total != usize_ || hasher.finalize() != crc {
            return bad(format!("{}: CRC mismatch (damaged)", name));
        }
        checked_any = true;
    }
    Ok(checked_any || count == 0)
}

/// MP4 / MOV: the top-level boxes must chain to the end of the file and
/// include the `moov` index without which players refuse the file. H.264 and
/// H.265 frames have to be where the index says.
fn check_isobmff(path: &Path) -> Result<bool, String> {
    let mut f = File::open(path).map_err(io_err)?;
    let len = f.metadata().map_err(io_err)?.len();
    let mut pos = 0u64;
    let mut moov = None;
    while pos + 8 <= len {
        let h = read_at(&mut f, pos, (len - pos).min(16) as usize)?;
        let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let kind = &h[4..8];
        if !kind.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
            if h[..8].iter().all(|&b| b == 0) {
                break; // zero padding after the last box
            }
            return bad(format!("damaged box at offset {}", pos));
        }
        if size == 1 {
            if h.len() < 16 {
                return bad("cut off");
            }
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
        } else if size == 0 {
            size = len - pos;
        }
        if size < 8 {
            return bad(format!("damaged box at offset {}", pos));
        }
        // Subtracted, not added: a damaged 64-bit size can be anything.
        if size > len - pos {
            return bad(format!(
                "'{}' box is cut off",
                String::from_utf8_lossy(kind)
            ));
        }
        if kind == b"moov" {
            // Behind the header, which a 64-bit size makes longer.
            let header = if h[..4] == [0, 0, 0, 1] { 16 } else { 8 };
            if size < header {
                return bad(format!("damaged box at offset {}", pos));
            }
            moov = Some((pos + header, size - header));
        }
        pos += size;
    }
    let Some((at, size)) = moov else {
        return bad("no 'moov' index (players cannot open it)");
    };
    if size > 64 << 20 {
        return Ok(true);
    }
    let index = read_at(&mut f, at, size as usize)?;
    let mut f = io::BufReader::with_capacity(256 * 1024, f);
    let mut now = f.stream_position().map_err(io_err)?;
    let mut read = |off: u64, out: &mut [u8]| {
        // A short way on, this stays in the buffer.
        let ok = f.seek_relative(off as i64 - now as i64).is_ok() && f.read_exact(out).is_ok();
        now = off + out.len() as u64;
        ok
    };
    if let Some(Some(at)) = stitch::first_misfit(&index, len, &mut read) {
        return bad(format!("damaged video data at {}%", at * 100 / len.max(1)));
    }
    Ok(true)
}

/// 7-Zip: the start header CRC and the CRC of the header at the end.
fn check_7z(path: &Path) -> Result<bool, String> {
    let mut f = File::open(path).map_err(io_err)?;
    let len = f.metadata().map_err(io_err)?.len();
    let h = read_at(&mut f, 0, 32)?;
    if &h[..6] != b"7z\xBC\xAF\x27\x1C" {
        return bad("no 7z signature");
    }
    if crc32fast::hash(&h[12..32]) as u64 != le32(&h, 8) {
        return bad("start header CRC mismatch (damaged)");
    }
    let (off, size, crc) = (le64(&h, 12), le64(&h, 20), le32(&h, 28));
    let at = 32u64.saturating_add(off);
    if at.saturating_add(size) > len || size > 256 << 20 {
        return bad("header is past the end (cut off)");
    }
    let next = read_at(&mut f, at, size as usize)?;
    if crc32fast::hash(&next) as u64 != crc {
        return bad("header CRC mismatch (damaged)");
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn sha(data: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(data);
        h.finish_hex()
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Fed in odd pieces, same digest as at once.
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let mut h = Sha256::new();
        for c in data.chunks(13) {
            h.update(c);
        }
        assert_eq!(h.finish_hex(), sha(&data));
    }

    struct Tmp(std::path::PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn tmp(name: &str, data: &[u8]) -> Tmp {
        let p = std::env::temp_dir().join(format!(
            "openrecover_verify_{}_{}",
            std::process::id(),
            name
        ));
        std::fs::File::create(&p).unwrap().write_all(data).unwrap();
        Tmp(p)
    }

    /// ZIP with one deflated entry (via flate2) and correct CRC / sizes.
    fn zip_with(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(data).unwrap();
        let comp = enc.finish().unwrap();
        let crc = crc32fast::hash(data);
        let name = b"a.txt";
        let mut z = Vec::new();
        z.extend_from_slice(b"PK\x03\x04\x14\x00\x00\x00\x08\x00\x00\x00\x00\x00");
        z.extend_from_slice(&crc.to_le_bytes());
        z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        z.extend_from_slice(&(data.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(name);
        z.extend_from_slice(&comp);
        let cd_off = z.len();
        z.extend_from_slice(b"PK\x01\x02\x14\x00\x14\x00\x00\x00\x08\x00\x00\x00\x00\x00");
        z.extend_from_slice(&crc.to_le_bytes());
        z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        z.extend_from_slice(&(data.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0u8; 12]); // extra, comment, disk, attrs
        z.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        z.extend_from_slice(name);
        let cd_size = z.len() - cd_off;
        z.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
        z.extend_from_slice(&(cd_size as u32).to_le_bytes());
        z.extend_from_slice(&(cd_off as u32).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z
    }

    #[test]
    fn zip_crc_is_checked() {
        let text: Vec<u8> = b"hello zip ".repeat(500);
        let good = zip_with(&text);
        let t = tmp("good.zip", &good);
        assert_eq!(verify_file(&t.0, "zip"), Verdict::Ok);

        // Same layout, but the compressed bytes were replaced (cluster reused).
        let mut broken = good.clone();
        for b in &mut broken[40..60] {
            *b ^= 0x5A;
        }
        let t = tmp("bad.zip", &broken);
        assert!(matches!(verify_file(&t.0, "docx"), Verdict::Bad(_)));

        let t = tmp("cut.zip", &good[..good.len() - 30]);
        assert!(matches!(verify_file(&t.0, "zip"), Verdict::Bad(_)));
    }

    #[test]
    fn mp4_boxes_with_64_bit_sizes_end() {
        let big = |kind: &[u8; 4], size: u64| {
            let mut b = 1u32.to_be_bytes().to_vec();
            b.extend_from_slice(kind);
            b.extend_from_slice(&size.to_be_bytes());
            b
        };
        let ftyp = [&[0, 0, 0, 16][..], b"ftypisom", &[0; 4]].concat();
        // Added to the offset, this size would lead back to the start.
        for size in [0u64.wrapping_sub(16), u64::MAX, 1 << 63, 7, 0] {
            let f = tmp("wrap.mp4", &[&ftyp[..], &big(b"mdat", size)].concat());
            assert!(check_isobmff(&f.0).is_err(), "{size:#x}");
        }
        let f = tmp("short.mp4", &[&ftyp[..], &big(b"moov", 12)].concat());
        assert!(check_isobmff(&f.0).is_err());
        let f = tmp("fine.mp4", &[&ftyp[..], &big(b"moov", 16)].concat());
        assert_eq!(check_isobmff(&f.0), Ok(true));
    }

    #[test]
    fn images_pdf_and_mp4_are_checked() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(8, 8)
            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let t = tmp("ok.png", &png);
        assert_eq!(verify_file(&t.0, "png"), Verdict::Ok);
        let t = tmp("cut.png", &png[..png.len() / 2]);
        assert!(matches!(verify_file(&t.0, "png"), Verdict::Bad(_)));
        // Same size, one byte of pixel data changed: only the chunk CRC shows it.
        let mut flipped = png.clone();
        let idat = flipped.windows(4).position(|w| w == b"IDAT").unwrap();
        flipped[idat + 6] ^= 0xFF;
        let t = tmp("flip.png", &flipped);
        assert!(
            matches!(verify_file(&t.0, "png"), Verdict::Bad(ref why) if why.contains("CRC")),
            "{:?}",
            verify_file(&t.0, "png")
        );
        // The GUI's full decoder is called on top of the structural checks.
        let t = tmp("ok2.png", &png);
        assert!(matches!(
            verify_file_with(&t.0, "png", Some(|_| Err("decoder says no".into()))),
            Verdict::Bad(ref why) if why.contains("decoder says no")
        ));
        let t = tmp("zero.jpg", &[0u8; 4096]);
        assert!(matches!(verify_file(&t.0, "jpg"), Verdict::Bad(_)));

        let mut pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n".to_vec();
        let xref = pdf.len();
        pdf.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \ntrailer\n<<>>\n");
        pdf.extend_from_slice(format!("startxref\n{}\n%%EOF\n", xref).as_bytes());
        let t = tmp("ok.pdf", &pdf);
        assert_eq!(verify_file(&t.0, "pdf"), Verdict::Ok);
        let mut moved = pdf.clone();
        moved[xref..xref + 4].copy_from_slice(b"zzzz");
        let t = tmp("bad.pdf", &moved);
        assert!(matches!(verify_file(&t.0, "pdf"), Verdict::Bad(_)));

        let mut mp4 = Vec::new();
        for (kind, body) in [(b"ftyp", 8usize), (b"moov", 24), (b"mdat", 100)] {
            mp4.extend_from_slice(&((body + 8) as u32).to_be_bytes());
            mp4.extend_from_slice(kind);
            mp4.extend(std::iter::repeat_n(7u8, body));
        }
        let t = tmp("ok.mp4", &mp4);
        assert_eq!(verify_file(&t.0, "mp4"), Verdict::Ok);
        let film = crate::core::stitch::tests::video(1, 200, false, false);
        let t = tmp("film.mp4", &film);
        assert_eq!(verify_file(&t.0, "mp4"), Verdict::Ok);
        let mut broken = film.clone();
        broken[film.len() / 2..][..600].fill(0x55);
        let t = tmp("broken.mp4", &broken);
        assert!(matches!(verify_file(&t.0, "mp4"), Verdict::Bad(_)));
        let t = tmp("cut.mp4", &mp4[..mp4.len() - 10]);
        assert!(matches!(verify_file(&t.0, "mp4"), Verdict::Bad(_)));

        let t = tmp("x.xyz", b"whatever");
        assert_eq!(verify_file(&t.0, "xyz"), Verdict::Unchecked);
    }
}
