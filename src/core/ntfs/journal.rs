//! Names of deleted files from the two NTFS journals.
//!
//! * `$Extend\$UsnJrnl:$J` notes every change to a file. A record with the
//!   "delete" reason gives the name, the folder and when it was deleted.
//! * `$LogFile` holds the last few seconds to hours of metadata changes. Index
//!   entries written into it (a name in a folder) survive there for a while.
//!
//! Neither holds file contents: these end up as name-only entries, through the
//! same filtering as the folder index leftovers.

use super::*;

/// Where the journal's `$J` stream is read at most (it is a few tens of MB,
/// behind a sparse run).
const MAX_USN_BYTES: u64 = 1 << 30;
/// `$LogFile` is 64 MB by default.
const MAX_LOG_BYTES: u64 = 256 << 20;
const RECORD_LOGFILE: u64 = 2;
const RECORD_EXTEND: u64 = 11;
const USN_REASON_FILE_DELETE: u32 = 0x0000_0200;

type Runs = Vec<(Option<u64>, u64)>;

fn utf16(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect()
}

fn le16(b: &[u8], o: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        b.get(o..o + 2)?.try_into().ok()?,
    )))
}

fn le32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn le64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Calls `f` with each attribute of a fixed-up record.
pub(super) fn for_attributes(rec: &[u8], mut f: impl FnMut(u32, &[u8])) {
    let Some(mut off) = le16(rec, 20) else {
        return;
    };
    while off + 16 <= rec.len() {
        let (Some(kind), Some(len)) = (le32(rec, off), le32(rec, off + 4)) else {
            return;
        };
        let len = len as usize;
        if kind == ATTR_END || len < 16 || off + len > rec.len() {
            return;
        }
        f(kind, &rec[off..off + len]);
        off += len;
    }
}

fn attribute_name(attr: &[u8]) -> Option<String> {
    let len = usize::from(*attr.get(9)?);
    let at = le16(attr, 10)?;
    Some(String::from_utf16_lossy(&utf16(
        attr.get(at..at + len * 2)?,
    )))
}

/// (first VCN, runs, data size) of a non-resident attribute.
fn non_resident(attr: &[u8], total_clusters: u64) -> Option<(u64, Runs, u64)> {
    if attr.get(8) != Some(&1) {
        return None;
    }
    let runs = parse_dataruns(attr.get(le16(attr, 32)?..)?);
    let inside = runs
        .iter()
        .all(|&(lcn, n)| lcn.is_none_or(|l| l.saturating_add(n) <= total_clusters));
    inside.then_some((le64(attr, 16)?, runs, le64(attr, 48)?))
}

/// Runs and size of the data stream `name` of record `seg`, following its
/// `$ATTRIBUTE_LIST` into other records.
fn stream_runs(
    dev: &dyn BlockDevice,
    info: &NtfsVolumeInfo,
    seg: u64,
    name: &str,
    read_mft_seg: &(dyn Fn(u64) -> Option<Vec<u8>> + Sync),
) -> Option<(Runs, u64)> {
    let base = read_mft_seg(seg)?;
    let mut others = Vec::new();
    for_attributes(&base, |kind, attr| {
        if kind != ATTR_ATTRIBUTE_LIST {
            return;
        }
        let list = if attr.get(8) == Some(&0) {
            le16(attr, 20)
                .zip(le32(attr, 16))
                .and_then(|(at, len)| Some(attr.get(at..at + len as usize)?.to_vec()))
        } else {
            non_resident(attr, info.total_clusters).and_then(|(_, runs, size)| {
                read_runs_bytes(dev, &runs, info.cluster_size, 0, size.min(1 << 20) as usize).ok()
            })
        };
        let Some(list) = list else { return };
        let mut p = 0;
        while p + 26 <= list.len() {
            let len = le16(&list, p + 4).unwrap_or(0);
            if len < 26 || p + len > list.len() {
                break;
            }
            let (n, at) = (usize::from(list[p + 6]), usize::from(list[p + 7]));
            let named = list
                .get(p + at..p + at + n * 2)
                .is_some_and(|b| String::from_utf16_lossy(&utf16(b)) == name);
            if le32(&list, p) == Some(ATTR_DATA) && named {
                let other = le64(&list, p + 16).unwrap_or(0) & 0x0000_FFFF_FFFF_FFFF;
                if other != seg && !others.contains(&other) {
                    others.push(other);
                }
            }
            p += len;
        }
    });

    let mut pieces = Vec::new();
    let records = std::iter::once(base).chain(others.into_iter().filter_map(read_mft_seg));
    for rec in records {
        for_attributes(&rec, |kind, attr| {
            if kind == ATTR_DATA && attribute_name(attr).as_deref() == Some(name) {
                pieces.extend(non_resident(attr, info.total_clusters));
            }
        });
    }
    pieces.sort_by_key(|p| p.0);
    // Only the first piece carries the size.
    let size = pieces.first()?.2;
    Some((pieces.into_iter().flat_map(|p| p.1).collect(), size))
}

/// Whether record `dir` still is the folder a reference with `seq` meant.
fn is_folder(records: &HashMap<u64, CompactRecord>, dir: u64, seq: u16) -> bool {
    dir == FILE_NUMBER_ROOT
        || records.get(&dir).is_some_and(|r| {
            r.is_dir && (r.seq == seq || (!r.in_use && r.seq == seq.wrapping_add(1)))
        })
}

fn printable(units: &[u16]) -> bool {
    !units.is_empty() && units.iter().all(|u| (0x20..0xFFFE).contains(u))
}

/// The deletions recorded in a run of `$J` bytes: (folder, name).
fn usn_deletions(
    buf: &[u8],
    records: &HashMap<u64, CompactRecord>,
    out: &mut Vec<(u64, SlackName)>,
) {
    let mut p = 0;
    while p + 60 <= buf.len() {
        let len = le32(buf, p).unwrap_or(0) as usize;
        let major = le16(buf, p + 4).unwrap_or(0);
        if !(60..=1024).contains(&len)
            || !len.is_multiple_of(8)
            || !matches!(major, 2 | 3)
            || p + len > buf.len()
        {
            p += 8;
            continue;
        }
        let r = &buf[p..p + len];
        p += len;
        // Version 3 has 128-bit file references; NTFS uses the low 64 bits.
        let (parent_at, time_at, reason_at) = if major == 2 {
            (16, 32, 40)
        } else {
            (24, 48, 56)
        };
        let attrs_at = reason_at + 12;
        let (Some(file), Some(parent), Some(time), Some(reason), Some(attrs)) = (
            le64(r, 8),
            le64(r, parent_at),
            le64(r, time_at),
            le32(r, reason_at),
            le32(r, attrs_at),
        ) else {
            continue;
        };
        // FILE_ATTRIBUTE_DIRECTORY = 0x10.
        if reason & USN_REASON_FILE_DELETE == 0 || attrs & 0x10 != 0 {
            continue;
        }
        let dir = parent & 0x0000_FFFF_FFFF_FFFF;
        if !is_folder(records, dir, (parent >> 48) as u16) {
            continue;
        }
        let Some(name) = le16(r, attrs_at + 4)
            .zip(le16(r, attrs_at + 6))
            .and_then(|(len, at)| r.get(at..at + len))
            .map(utf16)
            .filter(|n| printable(n))
        else {
            continue;
        };
        let file_seg = file & 0x0000_FFFF_FFFF_FFFF;
        out.push((
            dir,
            SlackName {
                file_seg,
                name: String::from_utf16_lossy(&name),
                size: 0,
                modified_unix: filetime_to_unix(time),
                source: EntrySource::Usn(file_seg),
            },
        ));
    }
}

/// Folder index entries found anywhere in a fixed-up `$LogFile` page.
fn log_page_names(
    page: &[u8],
    records: &HashMap<u64, CompactRecord>,
    out: &mut Vec<(u64, SlackName)>,
) {
    // 1990-01-01 and 2100-01-01 as FILETIME: random bytes rarely fall inside.
    const SANE: std::ops::Range<u64> = 122_756_256_000_000_000..157_469_184_000_000_000;
    let mut p = 0x40;
    while p + 16 + 66 <= page.len() {
        let at = p;
        p += 8;
        let (Some(entry_len), Some(key_len)) = (le16(page, at + 8), le16(page, at + 10)) else {
            continue;
        };
        let k = at + 16;
        let name_len = usize::from(page[k + 64]);
        let ns = page[k + 65];
        if name_len == 0
            || ns > 3
            || ns == FILE_NAME_DOS
            || key_len != 66 + name_len * 2
            || entry_len < 16 + key_len
            || entry_len > 16 + key_len + 15
            || k + key_len > page.len()
        {
            continue;
        }
        let (Some(file), Some(parent), Some(modified), Some(size), Some(attrs)) = (
            le64(page, at),
            le64(page, k),
            le64(page, k + 16),
            le64(page, k + 48),
            le32(page, k + 56),
        ) else {
            continue;
        };
        let dir = parent & 0x0000_FFFF_FFFF_FFFF;
        if attrs & FILE_ATTR_DIRECTORY != 0
            || !SANE.contains(&modified)
            || !is_folder(records, dir, (parent >> 48) as u16)
        {
            continue;
        }
        let units = utf16(&page[k + 66..k + key_len]);
        if !printable(&units) {
            continue;
        }
        let file_seg = file & 0x0000_FFFF_FFFF_FFFF;
        out.push((
            dir,
            SlackName {
                file_seg,
                name: String::from_utf16_lossy(&units),
                size,
                modified_unix: filetime_to_unix(modified),
                source: EntrySource::LogFile(file_seg),
            },
        ));
    }
}

/// Names of deleted files from `$UsnJrnl` and `$LogFile`, as (folder, name).
pub(super) fn names(
    dev: &dyn BlockDevice,
    info: &NtfsVolumeInfo,
    records: &HashMap<u64, CompactRecord>,
    read_mft_seg: &(dyn Fn(u64) -> Option<Vec<u8>> + Sync),
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> Vec<(u64, SlackName)> {
    let mut out = Vec::new();
    let mut report = |done: u64, total: u64, found: usize| {
        progress_cb(ScanEvent::Progress {
            stage: "NTFS Journal".to_string(),
            fraction: done as f32 / total.max(1) as f32,
            found_count: found,
            detail: format!("{}/{} MB", done >> 20, total >> 20),
        });
    };

    let journal = records
        .iter()
        .find(|(_, r)| r.in_use && r.parent_seg == RECORD_EXTEND && r.name == "$UsnJrnl")
        .and_then(|(&seg, _)| stream_runs(dev, info, seg, "$J", read_mft_seg));
    if let Some((runs, _)) = journal {
        // The front of `$J` is one huge hole: only the allocated runs are read.
        let total = runs
            .iter()
            .filter(|r| r.0.is_some())
            .map(|r| r.1.saturating_mul(info.cluster_size))
            .fold(0u64, u64::saturating_add)
            .min(MAX_USN_BYTES);
        let mut done = 0u64;
        for (lcn, count) in runs.into_iter().filter_map(|(l, n)| Some((l?, n))) {
            let start = lcn.saturating_mul(info.cluster_size);
            let len = count.saturating_mul(info.cluster_size);
            let mut at = 0;
            while at < len && done < total && !cancel.load(Ordering::Relaxed) {
                let want = (len - at).min(1 << 20) as usize;
                if let Ok(buf) = dev.read_at(start + at, want) {
                    usn_deletions(&buf, records, &mut out);
                }
                at += want as u64;
                done += want as u64;
                report(done, total, out.len());
            }
        }
    }

    if let Some((runs, size)) = stream_runs(dev, info, RECORD_LOGFILE, "", read_mft_seg) {
        let total = size.min(MAX_LOG_BYTES);
        let mut at = 0u64;
        while at < total && !cancel.load(Ordering::Relaxed) {
            let want = (total - at).min(1 << 20) as usize;
            let Ok(mut buf) = read_runs_bytes(dev, &runs, info.cluster_size, at, want) else {
                break;
            };
            for page in buf.as_chunks_mut::<4096>().0 {
                if fixup_with_signature(page, info.sector_size as usize, b"RCRD") {
                    log_page_names(page, records, &mut out);
                }
            }
            at += want as u64;
            report(at, total, out.len());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        make_fn_attr, make_mft_record, make_nonres_data, ntfs_with_live_file, MemDevice,
    };
    use super::*;

    const CL: usize = 4096;

    fn filetime(unix: u64) -> u64 {
        (unix + 11_644_473_600) * 10_000_000
    }

    fn put_record(img: &mut [u8], n: usize, rec: Vec<u8>) {
        let at = 2 * CL + n * 1024;
        img[at..at + 1024].copy_from_slice(&rec);
    }

    /// A `$DATA` attribute named `$J` over one cluster run.
    fn journal_stream(lcn: u8) -> Vec<u8> {
        let mut a = vec![0u8; 80];
        a[0..4].copy_from_slice(&ATTR_DATA.to_le_bytes());
        a[4..8].copy_from_slice(&80u32.to_le_bytes());
        a[8] = 1;
        a[9] = 2;
        a[10..12].copy_from_slice(&64u16.to_le_bytes());
        a[32..34].copy_from_slice(&72u16.to_le_bytes());
        a[48..56].copy_from_slice(&(CL as u64).to_le_bytes());
        a[64..68].copy_from_slice(&[b'$', 0, b'J', 0]);
        a[72..75].copy_from_slice(&[0x11, 1, lcn]);
        a
    }

    fn usn(name: &str, file: u64, parent: u64, reason: u32, when: u64) -> Vec<u8> {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let len = (60 + name.len() + 7) & !7;
        let mut r = vec![0u8; len];
        r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        r[4..6].copy_from_slice(&2u16.to_le_bytes());
        r[8..16].copy_from_slice(&file.to_le_bytes());
        r[16..24].copy_from_slice(&parent.to_le_bytes());
        r[32..40].copy_from_slice(&filetime(when).to_le_bytes());
        r[40..44].copy_from_slice(&reason.to_le_bytes());
        r[56..58].copy_from_slice(&(name.len() as u16).to_le_bytes());
        r[58..60].copy_from_slice(&60u16.to_le_bytes());
        r[60..60 + name.len()].copy_from_slice(&name);
        r
    }

    /// A `$LogFile` record page with one folder index entry inside.
    fn log_page(name: &str, parent: u64, size: u64, when: u64) -> Vec<u8> {
        let mut page = vec![0u8; CL];
        page[0..4].copy_from_slice(b"RCRD");
        page[4..6].copy_from_slice(&0x28u16.to_le_bytes());
        page[6..8].copy_from_slice(&9u16.to_le_bytes());
        let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let key = 66 + units.len();
        let at = 0x100;
        page[at..at + 8].copy_from_slice(&40u64.to_le_bytes());
        page[at + 8..at + 10].copy_from_slice(&(((16 + key + 7) & !7) as u16).to_le_bytes());
        page[at + 10..at + 12].copy_from_slice(&(key as u16).to_le_bytes());
        let k = at + 16;
        page[k..k + 8].copy_from_slice(&parent.to_le_bytes());
        page[k + 16..k + 24].copy_from_slice(&filetime(when).to_le_bytes());
        page[k + 48..k + 56].copy_from_slice(&size.to_le_bytes());
        page[k + 64] = (units.len() / 2) as u8;
        page[k + 65] = 1;
        page[k + 66..k + 66 + units.len()].copy_from_slice(&units);
        // Update sequence: the last two bytes of each sector move into the array.
        page[0x28..0x2A].copy_from_slice(&[7, 0]);
        for s in 0..8 {
            let end = (s + 1) * 512 - 2;
            let usa = 0x2A + s * 2;
            page.copy_within(end..end + 2, usa);
            page[end..end + 2].copy_from_slice(&[7, 0]);
        }
        page
    }

    #[test]
    fn deleted_names_come_back_from_both_journals() {
        let mut img = ntfs_with_live_file();
        let root = 5 | (5u64 << 48);
        let mut logfile = make_fn_attr("$LogFile", 5, 5);
        logfile.extend_from_slice(&make_nonres_data(&[0x11, 1, 30], CL as u64));
        put_record(&mut img, 2, make_mft_record(2, FLAG_IN_USE, &logfile));
        let extend = make_fn_attr("$Extend", 5, 5);
        put_record(
            &mut img,
            11,
            make_mft_record(11, FLAG_IN_USE | FLAG_IS_DIR, &extend),
        );
        let mut jrnl = make_fn_attr("$UsnJrnl", 11, 11);
        jrnl.extend_from_slice(&journal_stream(32));
        put_record(&mut img, 18, make_mft_record(1, FLAG_IN_USE, &jrnl));

        let records = [
            usn("budget.xlsx", 40, root, 0x8000_0200, 1_700_000_000),
            // Only changed, not deleted.
            usn("kept.docx", 41, root, 0x8000_0001, 1_700_000_000),
            // Still described by its (deleted) record: the normal scan has it.
            usn("photo.jpg", 9, root, 0x8000_0200, 1_700_000_000),
        ]
        .concat();
        img[32 * CL..32 * CL + records.len()].copy_from_slice(&records);
        img[30 * CL..31 * CL].copy_from_slice(&log_page("letter.odt", root, 1234, 1_650_000_000));

        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let never = AtomicBool::new(false);
        let (entries, _) = scan_ntfs_full(&dev, false, true, &never, &mut |_| {}).unwrap();
        let find = |name: &str| entries.iter().find(|e| e.rel_path == name);
        let budget = find("budget.xlsx").expect("from the change journal");
        assert_eq!(budget.health, FileHealth::NameOnly);
        assert_eq!(budget.modified_unix, 1_700_000_000);
        assert_eq!(budget.source, EntrySource::Usn(40));
        let letter = find("letter.odt").expect("from $LogFile");
        assert_eq!((letter.size, letter.health), (1234, FileHealth::NameOnly));
        assert!(find("kept.docx").is_none());
        let photos: Vec<_> = entries
            .iter()
            .filter(|e| e.rel_path == "photo.jpg")
            .collect();
        assert_eq!(photos.len(), 1);
        assert_eq!(photos[0].health, FileHealth::Intact);
    }
}
