//! Read-only disk viewer: what a sector holds, searching for bytes, and the
//! offsets typed into the "go to" box. Nothing here writes; the viewer reads
//! through the same read-only [`BlockDevice`] as the scans.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::device::BlockDevice;
use crate::core::fat::fat_dir_entries;

/// Bytes shown at a time: one sector.
pub const PAGE: usize = 512;
/// Bytes per row.
pub const ROW: usize = 16;

/// One named part of a structure, at `start..start + len` of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub start: usize,
    pub len: usize,
    pub name: String,
    pub value: String,
}

/// A structure recognized in a sector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Structure {
    pub title: &'static str,
    pub fields: Vec<Field>,
}

fn u16_at(b: &[u8], at: usize) -> u64 {
    u64::from(u16::from_le_bytes([b[at], b[at + 1]]))
}

fn u32_at(b: &[u8], at: usize) -> u64 {
    u64::from(u32::from_le_bytes(b[at..at + 4].try_into().unwrap()))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn text_at(b: &[u8], at: usize, len: usize) -> String {
    String::from_utf8_lossy(&b[at..at + len])
        .trim_end_matches(['\0', ' '])
        .to_string()
}

fn guid_at(b: &[u8], at: usize) -> String {
    let g = &b[at..at + 16];
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{}",
        u32::from_le_bytes(g[0..4].try_into().unwrap()),
        u16::from_le_bytes([g[4], g[5]]),
        u16::from_le_bytes([g[6], g[7]]),
        g[8],
        g[9],
        g[10..16]
            .iter()
            .map(|x| format!("{x:02X}"))
            .collect::<String>()
    )
}

/// Builds the field list of a structure.
struct Fields(Vec<Field>);

impl Fields {
    fn add(&mut self, start: usize, len: usize, name: impl Into<String>, value: impl ToString) {
        self.0.push(Field {
            start,
            len,
            name: name.into(),
            value: value.to_string(),
        });
    }

    fn num(&mut self, b: &[u8], start: usize, len: usize, name: &str) {
        let v = match len {
            1 => u64::from(b[start]),
            2 => u16_at(b, start),
            4 => u32_at(b, start),
            _ => u64_at(b, start),
        };
        self.add(start, len, name, v);
    }
}

/// What the sector `page`, read at byte `offset` of the device, holds, when
/// it is a structure the scans know.
pub fn identify(page: &[u8], offset: u64) -> Option<Structure> {
    if page.len() < PAGE {
        return None;
    }
    let mut f = Fields(Vec::new());
    let title = if &page[3..11] == b"NTFS    " {
        f.add(3, 8, "OEM ID", "NTFS");
        f.num(page, 11, 2, "Bytes per sector");
        f.num(page, 13, 1, "Sectors per cluster");
        f.num(page, 40, 8, "Total sectors");
        f.num(page, 48, 8, "$MFT cluster");
        f.num(page, 56, 8, "$MFTMirr cluster");
        f.add(64, 1, "Clusters per record", page[64] as i8);
        f.add(72, 8, "Serial number", format!("{:016X}", u64_at(page, 72)));
        "NTFS boot sector"
    } else if &page[3..11] == b"EXFAT   " {
        f.add(3, 8, "OEM ID", "EXFAT");
        f.num(page, 64, 8, "Partition offset (sectors)");
        f.num(page, 72, 8, "Volume length (sectors)");
        f.num(page, 80, 4, "FAT offset (sectors)");
        f.num(page, 84, 4, "FAT length (sectors)");
        f.num(page, 88, 4, "Cluster heap offset (sectors)");
        f.num(page, 92, 4, "Cluster count");
        f.num(page, 96, 4, "Root folder cluster");
        f.add(
            100,
            4,
            "Serial number",
            format!("{:08X}", u32_at(page, 100)),
        );
        f.add(108, 1, "Bytes per sector", 1u64 << page[108].min(31));
        f.add(109, 1, "Sectors per cluster", 1u64 << page[109].min(31));
        "exFAT boot sector"
    } else if &page[82..90] == b"FAT32   " {
        f.num(page, 11, 2, "Bytes per sector");
        f.num(page, 13, 1, "Sectors per cluster");
        f.num(page, 14, 2, "Reserved sectors");
        f.num(page, 16, 1, "FATs");
        f.num(page, 32, 4, "Total sectors");
        f.num(page, 36, 4, "FAT size (sectors)");
        f.num(page, 44, 4, "Root folder cluster");
        f.add(67, 4, "Serial number", format!("{:08X}", u32_at(page, 67)));
        f.add(71, 11, "Label", text_at(page, 71, 11));
        "FAT32 boot sector"
    } else if &page[..8] == b"EFI PART" {
        f.add(0, 8, "Signature", "EFI PART");
        f.num(page, 24, 8, "This header (LBA)");
        f.num(page, 32, 8, "Backup header (LBA)");
        f.num(page, 40, 8, "First usable LBA");
        f.num(page, 48, 8, "Last usable LBA");
        f.add(56, 16, "Disk GUID", guid_at(page, 56));
        f.num(page, 72, 8, "Partition entries (LBA)");
        f.num(page, 80, 4, "Partition entries");
        f.num(page, 84, 4, "Entry size");
        "GPT header"
    } else if &page[..4] == b"FILE" || &page[..4] == b"BAAD" {
        let flags = u16_at(page, 22);
        f.add(0, 4, "Signature", text_at(page, 0, 4));
        f.num(page, 16, 2, "Sequence number");
        f.num(page, 18, 2, "Hard links");
        f.num(page, 20, 2, "First attribute at");
        let state = match (flags & 1 != 0, flags & 2 != 0) {
            (true, true) => "in use, folder",
            (true, false) => "in use, file",
            (false, true) => "deleted folder",
            (false, false) => "deleted file",
        };
        f.add(22, 2, "Flags", state);
        f.num(page, 24, 4, "Bytes in use");
        f.add(
            32,
            8,
            "Base record",
            u64_at(page, 32) & 0x0000_FFFF_FFFF_FFFF,
        );
        f.num(page, 44, 4, "Record number");
        "NTFS file record"
    } else if offset.is_multiple_of(1024) && u16_at(page, 0x38) == 0xEF53 {
        f.num(page, 0, 4, "Inodes");
        f.num(page, 4, 4, "Blocks");
        f.add(24, 4, "Block size", 1024u64 << u32_at(page, 24).min(16));
        f.num(page, 32, 4, "Blocks per group");
        f.add(0x38, 2, "Magic", "EF53");
        f.add(0x78, 16, "Volume name", text_at(page, 0x78, 16));
        "ext2/3/4 superblock"
    } else if page[510..512] == [0x55, 0xAA] && mbr_entries_ok(page) {
        for i in 0..4 {
            let e = 446 + i * 16;
            if page[e + 4] == 0 {
                continue;
            }
            f.add(
                e,
                16,
                format!("Partition {}", i + 1),
                format!(
                    "type {:02X}, start {}, {} sectors{}",
                    page[e + 4],
                    u32_at(page, e + 8),
                    u32_at(page, e + 12),
                    if page[e] == 0x80 { ", active" } else { "" }
                ),
            );
        }
        f.add(510, 2, "Signature", "55 AA");
        "MBR partition table"
    } else if let Some(fields) = exfat_entries(page) {
        f.0 = fields;
        "exFAT folder entries"
    } else {
        f.0 = fat_entries(page)?;
        "FAT folder entries"
    };
    Some(Structure { title, fields: f.0 })
}

/// Whether the four MBR entries are empty or plausible.
fn mbr_entries_ok(page: &[u8]) -> bool {
    let entries: Vec<&[u8]> = (0..4).map(|i| &page[446 + i * 16..462 + i * 16]).collect();
    entries.iter().all(|e| e[0] == 0 || e[0] == 0x80) && entries.iter().any(|e| e[4] != 0)
}

/// The 8.3 entries of a sector of FAT folder entries.
fn fat_entries(page: &[u8]) -> Option<Vec<Field>> {
    let dot = &page[..11] == b".          ";
    if !dot && !crate::core::fat::old_dirs::fat_entries_here(page) {
        return None;
    }
    let base = page.as_ptr() as usize;
    let mut out = Vec::new();
    for (e, name) in fat_dir_entries(page) {
        let at = e.as_ptr() as usize - base;
        let first = (u32_at(e, 20) & 0xFFFF) << 16 | (u32_at(e, 26) & 0xFFFF);
        let kind = if e[11] & 0x10 != 0 { "folder" } else { "file" };
        let deleted = if e[0] == 0xE5 { ", deleted" } else { "" };
        out.push(Field {
            start: at,
            len: 32,
            name,
            value: format!("{kind}{deleted}, cluster {first}, {} bytes", u32_at(e, 28)),
        });
    }
    (!out.is_empty() || dot).then_some(out)
}

/// The entries of a sector of exFAT folder entries.
fn exfat_entries(page: &[u8]) -> Option<Vec<Field>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut name = String::new();
    while at + 32 <= page.len() {
        let e = &page[at..at + 32];
        let kind = match e[0] & 0x7F {
            0x00 if e[0] == 0 => break,
            0x05 => {
                name.clear();
                if e[4] & 0x10 != 0 {
                    "Folder"
                } else {
                    "File"
                }
            }
            0x40 => {
                let value = format!("cluster {}, {} bytes", u32_at(e, 20), u64_at(e, 24));
                out.push(Field {
                    start: at,
                    len: 32,
                    name: "Stream".into(),
                    value,
                });
                at += 32;
                continue;
            }
            0x41 => {
                for pair in e[2..32].chunks_exact(2) {
                    let u = u16::from_le_bytes([pair[0], pair[1]]);
                    if u != 0 {
                        name.extend(char::decode_utf16([u]).map(|c| c.unwrap_or('?')));
                    }
                }
                out.push(Field {
                    start: at,
                    len: 32,
                    name: "Name".into(),
                    value: name.clone(),
                });
                at += 32;
                continue;
            }
            0x01 => "Allocation bitmap",
            0x02 => "Upcase table",
            0x03 => "Volume label",
            _ => return None,
        };
        if e[0] & 0x80 == 0 && e[0] & 0x7F != 0x05 {
            return None;
        }
        let state = if e[0] & 0x80 == 0 {
            "deleted"
        } else {
            "in use"
        };
        out.push(Field {
            start: at,
            len: 32,
            name: kind.into(),
            value: state.into(),
        });
        at += 32;
    }
    // A sector of zeros is no folder.
    out.iter()
        .any(|f| f.name != "Stream" && f.name != "Name")
        .then_some(out)
}

/// A byte offset from what was typed: decimal, `0x` hex, or hex with an `h`
/// at the end. Spaces and `_` are ignored.
pub fn parse_offset(text: &str) -> Option<u64> {
    let t: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if let Some(hex) = t.strip_suffix('h').or_else(|| t.strip_suffix('H')) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse().ok()
    }
}

/// The bytes to look for: hex pairs (`FF D8 FF`) when the text is only that,
/// else the text itself as UTF-8.
pub fn parse_needle(text: &str) -> Vec<u8> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let hex = compact.len() >= 2
        && compact.len().is_multiple_of(2)
        && compact.chars().all(|c| c.is_ascii_hexdigit())
        && text.trim().contains(' ');
    if hex {
        (0..compact.len())
            .step_by(2)
            .filter_map(|i| u8::from_str_radix(&compact[i..i + 2], 16).ok())
            .collect()
    } else {
        text.as_bytes().to_vec()
    }
}

const CHUNK: usize = 4 << 20;

/// The first offset at or after `from` where `needle` starts, reading forwards
/// in large chunks. `progress` gets the offset reached now and then.
pub fn find(
    dev: &dyn BlockDevice,
    from: u64,
    needle: &[u8],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> io::Result<Option<u64>> {
    if needle.is_empty() {
        return Ok(None);
    }
    let total = dev.total_size();
    let mut off = from;
    while off < total {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let want = (CHUNK + needle.len() - 1).min((total - off) as usize);
        let buf = dev.read_at(off, want)?;
        if buf.len() < needle.len() {
            break;
        }
        let first = needle[0];
        let mut i = 0;
        while let Some(p) = buf[i..=buf.len() - needle.len()]
            .iter()
            .position(|&b| b == first)
        {
            let at = i + p;
            if &buf[at..at + needle.len()] == needle {
                return Ok(Some(off + at as u64));
            }
            i = at + 1;
            if i > buf.len() - needle.len() {
                break;
            }
        }
        off += CHUNK as u64;
        progress(off.min(total));
    }
    Ok(None)
}

/// The first sector at or after `from` that is not all zeros.
pub fn next_data(
    dev: &dyn BlockDevice,
    from: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> io::Result<Option<u64>> {
    let total = dev.total_size();
    let mut off = from - from % PAGE as u64;
    while off < total {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let buf = dev.read_at(off, CHUNK.min((total - off) as usize))?;
        if buf.is_empty() {
            break;
        }
        if let Some(i) = buf.chunks(PAGE).position(|s| s.iter().any(|&b| b != 0)) {
            return Ok(Some(off + (i * PAGE) as u64));
        }
        off += buf.len() as u64;
        progress(off);
    }
    Ok(None)
}

/// The values the bytes at `at` of `page` read as, for the byte under the
/// pointer: `(label, value)` pairs.
pub fn values_at(page: &[u8], at: usize) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let rest = &page[at.min(page.len())..];
    if let Some(&b) = rest.first() {
        out.push(("u8", format!("{b}  ({b:#04X})")));
        out.push(("i8", (b as i8).to_string()));
    }
    if rest.len() >= 2 {
        let v = u16::from_le_bytes([rest[0], rest[1]]);
        out.push(("u16 LE", v.to_string()));
        out.push(("u16 BE", u16::from_be_bytes([rest[0], rest[1]]).to_string()));
    }
    if rest.len() >= 4 {
        let a: [u8; 4] = rest[..4].try_into().unwrap();
        out.push(("u32 LE", u32::from_le_bytes(a).to_string()));
        out.push(("u32 BE", u32::from_be_bytes(a).to_string()));
        out.push(("i32 LE", i32::from_le_bytes(a).to_string()));
    }
    if rest.len() >= 8 {
        let a: [u8; 8] = rest[..8].try_into().unwrap();
        out.push(("u64 LE", u64::from_le_bytes(a).to_string()));
    }
    out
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

    #[test]
    fn offsets_are_read_in_decimal_and_hex() {
        assert_eq!(parse_offset("4096"), Some(4096));
        assert_eq!(parse_offset("0x1000"), Some(4096));
        assert_eq!(parse_offset("1000h"), Some(4096));
        assert_eq!(parse_offset(" 1_048_576 "), Some(1 << 20));
        assert_eq!(parse_offset("abc"), None);
    }

    #[test]
    fn needles_are_hex_pairs_or_text() {
        assert_eq!(parse_needle("FF D8 FF"), vec![0xFF, 0xD8, 0xFF]);
        assert_eq!(parse_needle("PNG"), b"PNG".to_vec());
        assert_eq!(parse_needle("cafe"), b"cafe".to_vec());
    }

    #[test]
    fn find_crosses_chunk_borders_and_next_data_skips_zeros() {
        let mut img = vec![0u8; CHUNK + 4096];
        img[CHUNK - 2..CHUNK + 2].copy_from_slice(b"\xFF\xD8\xFF\xE0");
        let dev = MemDev(img);
        let never = AtomicBool::new(false);
        let at = find(&dev, 0, b"\xFF\xD8\xFF\xE0", &never, &mut |_| {}).unwrap();
        assert_eq!(at, Some(CHUNK as u64 - 2));
        assert_eq!(
            find(&dev, CHUNK as u64, b"\xFF\xD8", &never, &mut |_| {}).unwrap(),
            None
        );
        let data = next_data(&dev, 0, &never, &mut |_| {}).unwrap();
        assert_eq!(data, Some((CHUNK - 512) as u64));
    }

    #[test]
    fn boot_sectors_and_tables_are_recognized() {
        let mut s = vec![0u8; 512];
        s[3..11].copy_from_slice(b"NTFS    ");
        s[11..13].copy_from_slice(&512u16.to_le_bytes());
        s[13] = 8;
        s[48..56].copy_from_slice(&786432u64.to_le_bytes());
        s[510] = 0x55;
        s[511] = 0xAA;
        let st = identify(&s, 0).unwrap();
        assert_eq!(st.title, "NTFS boot sector");
        assert!(st
            .fields
            .iter()
            .any(|f| f.name == "$MFT cluster" && f.value == "786432"));

        let mut mbr = vec![0u8; 512];
        mbr[446] = 0x80;
        mbr[446 + 4] = 0x07;
        mbr[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
        mbr[446 + 12..446 + 16].copy_from_slice(&1000u32.to_le_bytes());
        mbr[510] = 0x55;
        mbr[511] = 0xAA;
        let st = identify(&mbr, 0).unwrap();
        assert_eq!(st.title, "MBR partition table");
        assert_eq!(
            st.fields[0].value,
            "type 07, start 2048, 1000 sectors, active"
        );

        assert_eq!(identify(&[0u8; 512], 0), None);
        assert_eq!(identify(&[0xAB; 512], 0), None);
    }

    #[test]
    fn folder_entries_are_listed() {
        let mut s = vec![0u8; 512];
        s[..11].copy_from_slice(b"NOTES   TXT");
        s[11] = 0x20;
        s[26..28].copy_from_slice(&7u16.to_le_bytes());
        s[28..32].copy_from_slice(&42u32.to_le_bytes());
        let st = identify(&s, 4096).unwrap();
        assert_eq!(st.title, "FAT folder entries");
        assert_eq!(st.fields[0].name, "NOTES.TXT");
        assert_eq!(st.fields[0].value, "file, cluster 7, 42 bytes");

        let mut x = vec![0u8; 512];
        x[0] = 0x85;
        x[1] = 2;
        x[32] = 0xC0;
        x[32 + 20..32 + 24].copy_from_slice(&9u32.to_le_bytes());
        x[32 + 24..32 + 32].copy_from_slice(&5u64.to_le_bytes());
        x[64] = 0xC1;
        for (i, u) in "a.jpg".encode_utf16().enumerate() {
            x[66 + i * 2..68 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        let st = identify(&x, 8192).unwrap();
        assert_eq!(st.title, "exFAT folder entries");
        let names: Vec<_> = st
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.value.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("File", "in use"),
                ("Stream", "cluster 9, 5 bytes"),
                ("Name", "a.jpg")
            ]
        );
    }

    #[test]
    fn values_under_the_pointer() {
        let v = values_at(&[0x01, 0x02, 0x03, 0x04, 0, 0, 0, 0], 0);
        assert!(v.contains(&("u16 LE", "513".to_string())));
        assert!(v.contains(&("u32 BE", "16909060".to_string())));
    }
}
