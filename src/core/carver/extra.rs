//! Text files (which have no signature), Windows programs, ISO and VHDX images.

use super::Extent;
use crate::core::device::BlockDevice;

type Found = (&'static str, &'static str, u64);

/// A text file this long is cut off.
const MAX_TEXT: u64 = 16 << 20;
/// Shorter runs of plain text are noise (NTFS keeps tiny files in the `$MFT`).
const MIN_PLAIN_TEXT: u64 = 128;

fn text_byte(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x20..=0x7E | 0x80..)
}

/// How many bytes at the start of `buf` are UTF-8 text. A character cut off by
/// the end of `buf` is left out.
fn text_len(buf: &[u8]) -> usize {
    let plain = buf.iter().position(|&b| !text_byte(b)).unwrap_or(buf.len());
    match std::str::from_utf8(&buf[..plain]) {
        Ok(_) => plain,
        Err(e) => e.valid_up_to(),
    }
}

/// The kind a text says it is in its first bytes.
fn declared_kind(head: &[u8]) -> Option<(&'static str, &'static str)> {
    let lower = head[..head.len().min(256)].to_ascii_lowercase();
    let starts = |p: &str| lower.starts_with(p.as_bytes());
    let has = |p: &str| lower.windows(p.len()).any(|w| w == p.as_bytes());
    if starts("<!doctype html") || starts("<html") {
        Some(("html", "HTML"))
    } else if starts("<?xml ") {
        Some(if has("<svg") {
            ("svg", "SVG")
        } else {
            ("xml", "XML")
        })
    } else if starts("<?php") {
        Some(("php", "PHP"))
    } else if starts("#!/") {
        let line = &lower[..lower
            .iter()
            .position(|&b| b == b'\n')
            .unwrap_or(lower.len())];
        let python = line.windows(6).any(|w| w == b"python");
        Some(if python { ("py", "PY") } else { ("sh", "SH") })
    } else if starts("#include ") || starts("#pragma once") {
        Some(("c", "C"))
    } else if (starts("{") || starts("[{")) && has("\":") {
        Some(("json", "JSON"))
    } else {
        None
    }
}

/// Plain text with no declared kind: a table when the first lines have the
/// same number of separators. `None` when it does not look written at all.
fn plain_kind(head: &[u8]) -> Option<(&'static str, &'static str)> {
    let head = &head[..head.len().min(512)];
    let lines: Vec<&[u8]> = head.split(|&b| b == b'\n').collect();
    // Two full lines and some spacing; a run of one repeated byte has neither.
    if lines.len() < 3
        || !head
            .iter()
            .any(|&b| matches!(b, b' ' | b',' | b';' | b'\t'))
    {
        return None;
    }
    let table = b",;\t".iter().any(|&sep| {
        let count = |l: &[u8]| l.iter().filter(|&&b| b == sep).count();
        let first = count(lines[0]);
        let full = &lines[..lines.len() - 1];
        // One comma a line is ordinary prose.
        let columns = if sep == b',' { 2 } else { 1 };
        first >= columns && full.len() >= 3 && full.iter().all(|l| count(l) == first)
    });
    Some(if table {
        ("csv", "CSV")
    } else {
        ("txt", "TXT")
    })
}

/// A text file starting at `off`. `before` is the sector in front of it, when
/// there is one: plain text only starts where that is not text as well.
pub(super) fn text(
    dev: &dyn BlockDevice,
    sec: &[u8],
    before: Option<&[u8]>,
    off: u64,
    allow: &dyn Fn(&str) -> bool,
) -> Option<Found> {
    let body = sec.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(sec);
    // Valid UTF-8, not only printable bytes: compressed data passes the latter
    // often enough to cost a read for thousands of sectors per gigabyte.
    let probe = &body[..body.len().min(256)];
    // A shorter file ends in zeros.
    let text = text_len(probe);
    if text < 32 || (text + 3 < probe.len() && probe[text] != 0) {
        return None;
    }
    let declared = declared_kind(body);
    if declared.is_none() && before.is_some_and(|b| b.iter().all(|&c| text_byte(c))) {
        return None;
    }
    let (ext, folder) = declared.or_else(|| plain_kind(body))?;
    if !allow(ext) {
        return None;
    }
    // Follow the text to the first byte that cannot be part of it.
    let mut size = 0u64;
    while size < MAX_TEXT {
        let chunk = dev.read_at(off + size, 64 * 1024).ok()?;
        let n = text_len(&chunk);
        size += n as u64;
        // A character may straddle the chunk: go on from where it starts.
        if chunk.len() < 64 * 1024 || n + 4 <= chunk.len() {
            break;
        }
    }
    let min = if declared.is_some() {
        32
    } else {
        MIN_PLAIN_TEXT
    };
    (size >= min).then_some((ext, folder, size))
}

fn le16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn le64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// A Windows program or library: the end of its last section (or signature).
pub(super) fn pe(dev: &dyn BlockDevice, off: u64, total: u64) -> Option<Found> {
    let head = dev.read_at(off, 8192).ok()?;
    let pe = le32(&head, 0x3C)? as usize;
    if !head.starts_with(b"MZ") || head.get(pe..pe + 4) != Some(b"PE\0\0") {
        return None;
    }
    let sections = usize::from(le16(&head, pe + 6)?);
    let opt_size = usize::from(le16(&head, pe + 20)?);
    let is_dll = le16(&head, pe + 22)? & 0x2000 != 0;
    let opt = pe + 24;
    let dirs = match le16(&head, opt)? {
        0x10B => opt + 96,
        0x20B => opt + 112,
        _ => return None,
    };
    if !(1..=96).contains(&sections) {
        return None;
    }
    // Data directory 4 is the signature, appended after the sections.
    // A program can have fewer of them: other data is there then.
    let mut end = match le32(&head, dirs - 4)? {
        0..=4 => 0,
        _ => u64::from(le32(&head, dirs + 32)?) + u64::from(le32(&head, dirs + 36)?),
    };
    for i in 0..sections {
        let at = opt + opt_size + i * 40;
        let (len, ptr) = (le32(&head, at + 16)?, le32(&head, at + 20)?);
        if len > 0 {
            end = end.max(u64::from(ptr) + u64::from(len));
        }
    }
    if !(512..=2 << 30).contains(&end) || off + end > total {
        return None;
    }
    Some(if is_dll {
        ("dll", "DLL", end)
    } else {
        ("exe", "EXE", end)
    })
}

/// ISO 9660: the volume descriptor sits 32 KB into the image.
pub(super) const ISO_DESCRIPTOR: u64 = 0x8000;

/// Size of the image whose primary volume descriptor is `sec`, at `at`.
pub(super) fn iso(sec: &[u8], at: u64, total: u64) -> Option<(u64, Found)> {
    if !sec.starts_with(b"\x01CD001\x01") || at < ISO_DESCRIPTOR {
        return None;
    }
    let start = at - ISO_DESCRIPTOR;
    let blocks = u64::from(le32(sec, 80)?);
    let block = u64::from(le16(sec, 128)?);
    let size = blocks.checked_mul(block)?;
    (block == 2048 && size > ISO_DESCRIPTOR && start + size <= total)
        .then_some((start, ("iso", "ISO", size)))
}

/// The root folder lists itself first, so a real image can be told from a
/// descriptor left over reused space.
pub(super) fn iso_extent(dev: &dyn BlockDevice, start: u64) -> Extent {
    let Ok(pvd) = dev.read_at(start + ISO_DESCRIPTOR, 2048) else {
        return Extent::Broken;
    };
    let Some(root) = le32(&pvd, 158) else {
        return Extent::Broken;
    };
    let ok = dev
        .read_at(start + u64::from(root) * 2048, 34)
        .is_ok_and(|d| {
            d.len() == 34 && d[0] >= 34 && le32(&d, 2) == Some(root) && d[32] == 1 && d[33] == 0
        });
    if ok {
        Extent::Confirmed
    } else {
        Extent::Broken
    }
}

const BAT_GUID: [u8; 16] = [
    0x66, 0x77, 0xC2, 0x2D, 0x23, 0xF6, 0x00, 0x42, 0x9D, 0x64, 0x11, 0x5E, 0x9B, 0xFD, 0x4A, 0x08,
];
const METADATA_GUID: [u8; 16] = [
    0x06, 0xA2, 0x7C, 0x8B, 0x90, 0x47, 0x9A, 0x4B, 0xB8, 0xFE, 0x57, 0x5F, 0x05, 0x0F, 0x88, 0x6E,
];
const FILE_PARAMETERS_GUID: [u8; 16] = [
    0x37, 0x67, 0xA1, 0xCA, 0x36, 0xFA, 0x43, 0x4D, 0xB3, 0xB6, 0x33, 0xF0, 0xAA, 0x44, 0xE7, 0x6B,
];

/// A VHDX does not state its length: it is where the last thing it points to
/// ends (log, regions, data blocks).
pub(super) fn vhdx(dev: &dyn BlockDevice, off: u64, total: u64) -> Option<Found> {
    let read = |at: u64, len: usize| dev.read_at(off.checked_add(at)?, len).ok();
    let regions = read(3 << 16, 64 << 10)?;
    if !regions.starts_with(b"regi") {
        return None;
    }
    let mut end = 1u64 << 20;
    let (mut bat, mut metadata) = (None, None);
    for i in 0..le32(&regions, 8)?.min(16) as usize {
        let e = regions.get(16 + i * 32..48 + i * 32)?;
        let (at, len) = (le64(e, 16)?, u64::from(le32(e, 24)?));
        end = end.max(at.checked_add(len)?);
        if e[..16] == BAT_GUID {
            bat = Some((at, len));
        } else if e[..16] == METADATA_GUID {
            metadata = Some(at);
        }
    }
    let header = read(1 << 16, 4096)?;
    if header.starts_with(b"head") {
        end = end.max(le64(&header, 72)?.checked_add(u64::from(le32(&header, 68)?))?);
    }
    let meta_at = metadata?;
    let table = read(meta_at, 64 << 10)?;
    if !table.starts_with(b"metadata") {
        return None;
    }
    let block = (0..usize::from(le16(&table, 10)?).min(64)).find_map(|i| {
        let e = table.get(32 + i * 32..64 + i * 32)?;
        if e[..16] != FILE_PARAMETERS_GUID {
            return None;
        }
        let v = read(meta_at + u64::from(le32(e, 16)?), 4)?;
        le32(&v, 0).map(u64::from)
    })?;
    let (bat_at, bat_len) = bat?;
    let entries = read(bat_at, bat_len.min(32 << 20) as usize)?;
    for e in entries.as_chunks::<8>().0 {
        let e = u64::from_le_bytes(*e);
        // States 6 and 7 are blocks with data; the offset is in MB.
        if e & 7 >= 6 {
            end = end.max((e >> 20).checked_mul(1 << 20)?.checked_add(block)?);
        }
    }
    (off.checked_add(end)? <= total).then_some(("vhdx", "VHDX", end))
}

#[cfg(test)]
mod tests {
    use super::super::{scan_carve, scan_carve_with};
    use super::pe;
    use crate::core::device::BlockDevice;
    use crate::core::types::{FileHealth, RecoveredEntry, ScanOptions};
    use std::io;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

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

    fn scan(disk: Vec<u8>) -> Vec<RecoveredEntry> {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        scan_carve(&dev, &AtomicBool::new(false), &mut |_| {})
            .unwrap()
            .0
    }

    fn listed(entries: &[RecoveredEntry]) -> Vec<(&str, u64)> {
        entries.iter().map(|e| (e.ext.as_str(), e.size)).collect()
    }

    fn put(disk: &mut [u8], at: usize, data: &[u8]) {
        disk[at..at + data.len()].copy_from_slice(data);
    }

    #[test]
    fn text_files_are_found_and_named_by_what_they_hold() {
        let notes = "Shopping list for Saturday\nmilk, bread and çay\n".repeat(20);
        let table = "name;amount;date\nrent;4500;2026-01-01\nfood;900;2026-01-03\n".repeat(4);
        let page = "<!DOCTYPE html>\n<html><body>Hello</body></html>\n";
        let json = "{\"name\": \"demo\", \"items\": [1, 2, 3], \"ok\": true}";
        let code = "#include <stdio.h>\nint main(void) { return 0; }\n";
        let files = [
            (notes.as_str(), "txt"),
            (table.as_str(), "csv"),
            (page, "html"),
            (json, "json"),
            (code, "c"),
        ];
        let mut disk = vec![0u8; 256 * 1024];
        for (i, (body, _)) in files.iter().enumerate() {
            put(&mut disk, 4096 + i * 16384, body.as_bytes());
        }
        let found = scan(disk);
        let expected: Vec<(&str, u64)> = files
            .iter()
            .map(|(body, ext)| (*ext, body.len() as u64))
            .collect();
        assert_eq!(listed(&found), expected);
    }

    #[test]
    fn noise_and_the_middle_of_a_text_are_not_files() {
        let mut disk = vec![0u8; 64 * 1024];
        // One repeated byte, short text, and binary that starts like text.
        put(&mut disk, 4096, &[b'Z'; 2048]);
        put(&mut disk, 8192, b"too short\nto be\na file\n");
        put(&mut disk, 12288, b"MAPPING \x01\x02\x03 and more");
        // A long text is one file, not one per sector.
        let long = "A line of a long report, repeated many times over.\n".repeat(200);
        put(&mut disk, 16384, long.as_bytes());
        assert_eq!(listed(&scan(disk)), [("txt", long.len() as u64)]);
    }

    #[test]
    fn only_the_asked_for_kinds_are_looked_for() {
        let mut disk = vec![0u8; 64 * 1024];
        put(
            &mut disk,
            4096,
            "one line here\nand another\n".repeat(10).as_bytes(),
        );
        put(
            &mut disk,
            16384,
            b"<!DOCTYPE html>\n<html><p>page</p></html>\n",
        );
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
        let opts = ScanOptions {
            carve_categories: Some(vec![crate::core::types::FileCategory::Documents]),
            ..Default::default()
        };
        let (found, _) =
            scan_carve_with(&dev, &opts, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(listed(&found), [("txt", 260)]);
    }

    #[test]
    fn a_program_with_few_directories_has_no_signature() {
        let mut f = program(false);
        let dirs = 0x98 + 112;
        put(&mut f, dirs + 32, &0x7000_0000u32.to_le_bytes());
        put(&mut f, dirs + 36, &64u32.to_le_bytes());
        put(&mut f, dirs - 4, &4u32.to_le_bytes());
        let size = |f: &[u8]| pe(&MemDev(f.to_vec()), 0, f.len() as u64).map(|r| r.2);
        assert_eq!(size(&f), Some(3072));
        put(&mut f, dirs - 4, &16u32.to_le_bytes());
        assert_eq!(size(&f), None, "a signature past the end");
        put(&mut f, dirs + 32, &3072u32.to_le_bytes());
        f.resize(3136, 1);
        assert_eq!(size(&f), Some(3136));
    }

    fn program(dll: bool) -> Vec<u8> {
        let mut f = vec![0u8; 3072];
        put(&mut f, 0, b"MZ");
        put(&mut f, 0x3C, &0x80u32.to_le_bytes());
        put(&mut f, 0x80, b"PE\0\0");
        put(&mut f, 0x86, &2u16.to_le_bytes()); // sections
        put(&mut f, 0x94, &240u16.to_le_bytes()); // optional header size
        let flags: u16 = if dll { 0x2022 } else { 0x0022 };
        put(&mut f, 0x96, &flags.to_le_bytes());
        put(&mut f, 0x98, &0x20Bu16.to_le_bytes());
        let table = 0x98 + 240;
        for (i, (len, ptr)) in [(512u32, 1024u32), (1024, 2048)].iter().enumerate() {
            put(&mut f, table + i * 40 + 16, &len.to_le_bytes());
            put(&mut f, table + i * 40 + 20, &ptr.to_le_bytes());
        }
        f
    }

    fn iso() -> Vec<u8> {
        let mut f = vec![0u8; 20 * 2048];
        let pvd = 0x8000;
        put(&mut f, pvd, b"\x01CD001\x01");
        put(&mut f, pvd + 80, &20u32.to_le_bytes());
        put(&mut f, pvd + 128, &2048u16.to_le_bytes());
        put(&mut f, pvd + 158, &18u32.to_le_bytes()); // root folder
        let root = 18 * 2048;
        f[root] = 34;
        put(&mut f, root + 2, &18u32.to_le_bytes());
        f[root + 32] = 1;
        f
    }

    fn vhdx() -> Vec<u8> {
        let mut f = vec![0u8; 4 << 20];
        put(&mut f, 0, b"vhdxfile");
        put(&mut f, 1 << 16, b"head");
        let regions = 3 << 16;
        put(&mut f, regions, b"regi");
        put(&mut f, regions + 8, &2u32.to_le_bytes());
        for (i, (guid, at)) in [
            (super::BAT_GUID, 1u64 << 20),
            (super::METADATA_GUID, 2 << 20),
        ]
        .iter()
        .enumerate()
        {
            let e = regions + 16 + i * 32;
            put(&mut f, e, guid);
            put(&mut f, e + 16, &at.to_le_bytes());
            put(&mut f, e + 24, &(1u32 << 20).to_le_bytes());
        }
        let meta = 2 << 20;
        put(&mut f, meta, b"metadata");
        put(&mut f, meta + 10, &1u16.to_le_bytes());
        put(&mut f, meta + 32, &super::FILE_PARAMETERS_GUID);
        put(&mut f, meta + 48, &(64u32 << 10).to_le_bytes());
        put(&mut f, meta + (64 << 10), &(1u32 << 20).to_le_bytes()); // block size
                                                                     // One data block at 3 MB.
        put(&mut f, 1 << 20, &((3u64 << 20) | 6).to_le_bytes());
        f
    }

    #[test]
    fn what_a_program_carries_inside_does_not_make_it_damaged() {
        let mut exe = program(false);
        put(
            &mut exe,
            2048,
            b"<?xml version=\"1.0\"?><assembly></assembly>\n",
        );
        let mut disk = vec![0u8; 64 * 1024];
        put(&mut disk, 4096, &exe);
        let found = scan(disk);
        let exe = found.iter().find(|e| e.ext == "exe").expect("the program");
        assert_eq!(exe.health, FileHealth::Intact);
    }

    #[test]
    fn programs_and_disc_and_disk_images_get_their_full_size() {
        let mut disk = vec![0u8; 8 << 20];
        put(&mut disk, 4096, &program(false));
        put(&mut disk, 65536, &program(true));
        put(&mut disk, 131_072, &iso());
        put(&mut disk, 1 << 20, &vhdx());
        let found = scan(disk);
        assert_eq!(
            listed(&found),
            [
                ("exe", 3072),
                ("dll", 3072),
                ("iso", 20 * 2048),
                ("vhdx", 4 << 20)
            ]
        );
        assert!(found.iter().all(|e| e.health == FileHealth::Intact));
    }
}
