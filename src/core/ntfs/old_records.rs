//! Files from before a format: `FILE` records of an earlier `$MFT`.
//!
//! A quick format writes a new, small `$MFT` and leaves the rest of the old one
//! where it was. Those records still hold names, folders and data runs, so the
//! whole volume is read once, every record-sized slot that holds a valid record
//! outside the current `$MFT` is collected, and the old tree is rebuilt from
//! their parent references.

use super::journal;
use super::*;
use crate::core::freespace::AllocMap;

/// Where the files found this way are listed.
pub const FOLDER: &str = "_OldRecords";

/// Records sit on 1 KB boundaries (4 KB ones too, which are 1 KB aligned).
const STEP: usize = 1024;
const CHUNK: usize = 4 << 20;
/// Entry ids of this pass start here, clear of record numbers and carved files.
const FIRST_ID: u64 = 2_000_000_000;
/// Cluster sizes NTFS volumes are formatted with.
const CLUSTER_SIZES: [u64; 8] = [4096, 512, 1024, 2048, 8192, 16384, 32768, 65536];
/// Files looked at to tell which cluster size the old volume used.
const SAMPLES: usize = 200;

struct Old {
    number: u64,
    meta: CompactRecord,
    data: Option<DataStreamSpec>,
}

/// Byte ranges of the current `$MFT`; its records belong to the normal scan.
fn current_mft(dev: &dyn BlockDevice) -> Vec<(u64, u64)> {
    let Ok((boot, _)) = crate::core::device::read_boot_sector(dev, FileSystemKind::Ntfs, &|b| {
        parse_boot_sector(b).is_ok()
    }) else {
        return Vec::new();
    };
    let Ok(info) = parse_boot_sector(&boot) else {
        return Vec::new();
    };
    let Some((mft0, spec)) = read_mft_record0(dev, &info, info.mft_start_lcn) else {
        return Vec::new();
    };
    let mut runs = spec.runs;
    extend_mft_runs(dev, &info, &mft0, &mut runs);
    runs.iter()
        .filter_map(|&(lcn, count)| {
            let start = lcn?.saturating_mul(info.cluster_size);
            Some((
                start,
                start.saturating_add(count.saturating_mul(info.cluster_size)),
            ))
        })
        .collect()
}

/// Whether `head` starts the way a file of this kind must; `None` for kinds
/// without a fixed start.
pub(crate) fn starts_like(ext: &str, head: &[u8]) -> Option<bool> {
    let magic: &[u8] = match ext {
        "jpg" | "jpeg" => b"\xFF\xD8\xFF",
        "png" => b"\x89PNG",
        "gif" => b"GIF8",
        "pdf" => b"%PDF",
        "zip" | "docx" | "xlsx" | "pptx" | "odt" | "jar" | "apk" => b"PK\x03\x04",
        "exe" | "dll" => b"MZ",
        "7z" => b"7z\xBC\xAF",
        "rar" => b"Rar!",
        "mp4" | "mov" | "m4a" | "heic" => return Some(head.get(4..8) == Some(b"ftyp")),
        _ => return None,
    };
    Some(head.starts_with(magic))
}

/// The cluster size at which the old files' data looks like what their names
/// promise, and how many of the looked-at files agreed.
fn old_cluster_size(dev: &dyn BlockDevice, found: &[Old], current: u64) -> (u64, usize, usize) {
    let samples: Vec<(String, u64)> = found
        .iter()
        .filter_map(|o| {
            let ext = o.meta.name.rsplit_once('.')?.1.to_ascii_lowercase();
            starts_like(&ext, &[])?;
            let data = o.data.as_ref().filter(|d| !d.compressed)?;
            Some((ext, data.runs.first()?.0?))
        })
        .take(SAMPLES)
        .collect();
    let score = |size: u64| {
        samples
            .iter()
            .filter(|(ext, lcn)| {
                dev.read_at(lcn.saturating_mul(size), 512)
                    .is_ok_and(|head| starts_like(ext, &head) == Some(true))
            })
            .count()
    };
    let mut best = (current, score(current));
    for size in CLUSTER_SIZES {
        // Only a clearly better size replaces the current one.
        let hits = if size == current { 0 } else { score(size) };
        if hits > best.1 {
            best = (size, hits);
        }
    }
    (best.0, best.1, samples.len())
}

/// What else looks at every part of the volume as this pass reads it: the
/// byte offset of a chunk, the bytes read there and how many of them are the
/// chunk itself (the rest is the start of the next one).
pub type ChunkHook<'a> = &'a mut dyn FnMut(u64, &[u8], usize);

/// Collects the records of the whole device that are not part of its current
/// `$MFT`.
fn collect(
    dev: &dyn BlockDevice,
    skip: &[(u64, u64)],
    hook: ChunkHook,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> Vec<Old> {
    let total = dev.total_size();
    let max_clusters = total / 512;
    // Parsed as they are met: a big volume leaves millions of records.
    let mut found: Vec<Old> = Vec::new();
    // Files described through an `$ATTRIBUTE_LIST`, finished once every
    // extension record has been seen.
    let mut listed: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut extensions: HashMap<u64, Vec<u8>> = HashMap::new();
    let mut long_names: HashMap<u64, String> = HashMap::new();
    let mut off = 0u64;
    let mut reported = 0u64;
    while off < total && !cancel.load(Ordering::Relaxed) {
        let len = (CHUNK as u64).min(total - off) as usize;
        // A record may run past the chunk: read its longest possible tail too.
        let want = (len + 4096).min((total - off) as usize);
        let buf = dev.read_at(off, want).unwrap_or_default();
        hook(off, &buf, len.min(buf.len()));
        let mut at = 0;
        while at + 48 <= len.min(buf.len()) {
            let pos = off + at as u64;
            let slot = &buf[at..];
            at += STEP;
            if !slot.starts_with(b"FILE") || skip.iter().any(|&(s, e)| (s..e).contains(&pos)) {
                continue;
            }
            // Records carry their own number from NTFS 3.1 on.
            let Some(rec) = read_record(slot).filter(|r| u16::from_le_bytes([r[4], r[5]]) >= 48)
            else {
                continue;
            };
            let base = u64::from_le_bytes(rec[32..40].try_into().unwrap_or_default())
                & 0x0000_FFFF_FFFF_FFFF;
            let number = u64::from(u32::from_le_bytes([rec[44], rec[45], rec[46], rec[47]]));
            if base != 0 {
                if let Some((_, m)) = parse_compact_record(&rec).filter(|(_, m)| !m.dos_name_only) {
                    long_names.insert(base, m.name);
                }
                extensions.insert(number, rec);
                continue;
            }
            let Some((_, meta)) = parse_compact_record(&rec) else {
                continue;
            };
            let mut has_list = false;
            journal::for_attributes(&rec, |kind, _| has_list |= kind == ATTR_ATTRIBUTE_LIST);
            let wanted = !meta.is_dir && meta.has_data;
            let data = (wanted && !has_list)
                .then(|| parse_unnamed_data_spec(&rec, number, max_clusters, None))
                .flatten();
            if wanted && has_list {
                listed.push((found.len(), rec));
            }
            found.push(Old { number, meta, data });
        }
        off += len as u64;
        if off - reported >= 64 << 20 || off >= total {
            reported = off;
            progress_cb(ScanEvent::Progress {
                stage: "Old Records".to_string(),
                fraction: off as f32 / total.max(1) as f32,
                found_count: found.len(),
                detail: format!("{}/{} MB", off >> 20, total >> 20),
            });
        }
    }

    let read_extension = |n: u64| extensions.get(&n).cloned();
    for (i, rec) in listed {
        let number = found[i].number;
        found[i].data = parse_unnamed_data_spec(&rec, number, max_clusters, Some(&read_extension));
    }
    for o in found.iter_mut().filter(|o| o.meta.dos_name_only) {
        if let Some(name) = long_names.get(&o.number) {
            o.meta.name.clone_from(name);
        }
    }
    found
}

/// The record at the start of `slot`, fixed up, when it is a whole, valid one.
fn read_record(slot: &[u8]) -> Option<Vec<u8>> {
    let size = u32::from_le_bytes(slot.get(28..32)?.try_into().ok()?) as usize;
    if !matches!(size, 1024 | 4096) {
        return None;
    }
    let mut rec = slot.get(..size)?.to_vec();
    apply_usa_fixup(&mut rec).then_some(rec)
}

/// Lists files described by records left over from an earlier file system on
/// this volume, under [`FOLDER`]. Reads the whole volume.
pub fn scan(
    dev: &Arc<dyn BlockDevice>,
    fs_kind: FileSystemKind,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_with(dev, fs_kind, &mut |_, _, _| {}, cancel, progress_cb)
}

/// [`scan`] that also hands every chunk it reads to `hook`, so other searches
/// of the whole volume need no read of their own.
pub fn scan_with(
    dev: &Arc<dyn BlockDevice>,
    fs_kind: FileSystemKind,
    hook: ChunkHook,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let skip = current_mft(dev.as_ref());
    let found = collect(dev.as_ref(), &skip, hook, cancel, progress_cb);
    if found.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let current = crate::core::device::read_boot_sector(dev.as_ref(), FileSystemKind::Ntfs, &|b| {
        parse_boot_sector(b).is_ok()
    })
    .ok()
    .and_then(|(b, _)| parse_boot_sector(&b).ok())
    .map_or(4096, |i| i.cluster_size);
    let (cluster, agreed, sampled) = old_cluster_size(dev.as_ref(), &found, current);
    let mut warnings = Vec::new();
    if sampled >= 5 && agreed * 10 < sampled * 3 {
        warnings.push(format!(
            "Old file records: only {agreed} of {sampled} checked files start as their type should; many may be unreadable"
        ));
    }

    let alloc = AllocMap::build(dev, fs_kind);
    let total = dev.total_size();
    // The folders (and files) by number; a reused number keeps its newest record.
    let mut records: HashMap<u64, CompactRecord> = HashMap::with_capacity(found.len());
    for o in &found {
        match records.get(&o.number) {
            Some(have) if have.seq >= o.meta.seq => {}
            _ => {
                records.insert(o.number, o.meta.clone());
            }
        }
    }

    let mut folders = FolderCache::new();
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for o in found {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // 0..16 are NTFS's own files.
        let Some(data) = o.data.filter(|_| o.number >= 16 && !o.meta.is_dir) else {
            continue;
        };
        if data.size > total || (data.resident.is_none() && data.runs.is_empty() && data.size > 0) {
            continue;
        }
        let first = data.runs.first().and_then(|r| r.0);
        let cut = data.is_cut(cluster);
        // The same record can be left in more than one place.
        if !seen.insert((o.number, o.meta.seq, data.size, o.meta.name.clone(), first)) {
            continue;
        }
        let mut path = match records.get(&o.number) {
            Some(r) if r.seq == o.meta.seq && r.name == o.meta.name => {
                reconstruct_path_cached(o.number, &records, &mut folders)
            }
            _ => format!("_Orphaned/{}", o.meta.name),
        };
        if path.starts_with("$Extend/") {
            continue;
        }
        path = format!("{FOLDER}/{path}");

        let (health, payload) = if data.size == 0 {
            (FileHealth::ZeroByte, FilePayload::Empty)
        } else if let Some(inline) = data.resident {
            let health = if inline.iter().all(|&b| b == 0) {
                FileHealth::LikelyTrimmedZero
            } else {
                FileHealth::Resident
            };
            (health, FilePayload::Inline(inline))
        } else {
            let end = data
                .runs
                .iter()
                .filter_map(|&(lcn, n)| Some(lcn?.saturating_add(n)))
                .max();
            let outside = end.is_some_and(|e| e.saturating_mul(cluster) > total);
            let reused = alloc.as_ref().is_some_and(|map| {
                data.runs.iter().any(|&(lcn, n)| {
                    lcn.is_some_and(|l| {
                        map.any_used(l.saturating_mul(cluster), n.saturating_mul(cluster))
                    })
                })
            });
            let health = if outside {
                FileHealth::PartialOrCorrupted
            } else if reused {
                FileHealth::Overwritten
            } else if !data.compressed
                && read_runs_bytes(
                    dev.as_ref(),
                    &data.runs,
                    cluster,
                    0,
                    (data.size as usize).min(4096),
                )
                .is_ok_and(|b| !b.is_empty() && b.iter().all(|&x| x == 0))
            {
                FileHealth::LikelyTrimmedZero
            } else if cut {
                FileHealth::PartialOrCorrupted
            } else {
                FileHealth::Intact
            };
            (
                health,
                FilePayload::Extents {
                    runs: data.runs,
                    unit_bytes: cluster,
                    file_size: data.size,
                    compressed: data.compressed,
                    compression_unit_bytes: data.compression_unit_clusters * cluster,
                },
            )
        };
        let ext = o
            .meta
            .name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        entries.push(RecoveredEntry {
            id: FIRST_ID + entries.len() as u64,
            rel_path: path,
            category: FileCategory::from_ext(&ext),
            ext,
            size: data.size,
            modified_unix: o.meta.modified_unix,
            fs_kind: FileSystemKind::Ntfs,
            health,
            source: EntrySource::Mft(o.number),
            payload,
        });
    }
    if !entries.is_empty() {
        warnings.push(format!(
            "Old file records: {} files from before a format are listed under {FOLDER}",
            entries.len()
        ));
    }
    Ok((entries, warnings))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        make_fn_attr, make_mft_record, make_nonres_data, make_res_attr, ntfs_with_bitmap, MemDevice,
    };
    use super::*;

    /// A record left over from before the format, written at byte `at`.
    fn leftover(img: &mut [u8], at: usize, number: u32, seq: u16, flags: u16, attrs: &[u8]) {
        let mut rec = make_mft_record(seq, flags, attrs);
        rec[28..32].copy_from_slice(&1024u32.to_le_bytes());
        rec[44..48].copy_from_slice(&number.to_le_bytes());
        img[at..at + 1024].copy_from_slice(&rec);
    }

    #[test]
    fn files_from_before_a_format_come_back_with_their_folders() {
        // A freshly formatted volume (nothing but the new $MFT and one deleted
        // file) with the old $MFT's records still further in.
        let mut img = ntfs_with_bitmap(false);
        let cl = 4096usize;
        let old_mft = 30 * cl;
        leftover(
            &mut img,
            old_mft,
            20,
            3,
            FLAG_IN_USE | FLAG_IS_DIR,
            &make_fn_attr("Photos", 5, 5),
        );
        let photo = b"\xFF\xD8\xFF\xE0 from before the format";
        img[40 * cl..40 * cl + photo.len()].copy_from_slice(photo);
        let mut attrs = make_fn_attr("holiday.jpg", 20, 3);
        attrs.extend_from_slice(&make_nonres_data(&[0x11, 1, 40], photo.len() as u64));
        leftover(&mut img, old_mft + 1024, 21, 1, FLAG_IN_USE, &attrs);
        // The same record twice (a second copy elsewhere) is listed once.
        leftover(&mut img, old_mft + 8 * 1024, 21, 1, FLAG_IN_USE, &attrs);
        let mut small = make_fn_attr("note.txt", 99, 1);
        small.extend_from_slice(&make_res_attr(ATTR_DATA, b"kept in the record"));
        leftover(&mut img, old_mft + 2048, 22, 1, FLAG_IN_USE, &small);

        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let never = AtomicBool::new(false);
        let (entries, warnings) = scan(&dev, FileSystemKind::Ntfs, &never, &mut |_| {}).unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "_OldRecords/Photos/holiday.jpg",
                "_OldRecords/_Orphaned/note.txt"
            ]
        );
        assert_eq!(entries[0].health, FileHealth::Intact);
        assert_eq!(entries[1].health, FileHealth::Resident);
        let got = crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1024).unwrap();
        assert_eq!(got, photo);
        assert!(
            warnings
                .iter()
                .any(|w| w.starts_with("Old file records: 2")),
            "{warnings:?}"
        );
    }

    #[test]
    fn an_old_cluster_size_is_worked_out_from_the_file_contents() {
        // The old volume used 512-byte clusters; the new one uses 4096.
        let mut img = ntfs_with_bitmap(false);
        let old_mft = 30 * 4096;
        for i in 0..6u32 {
            let lcn = 400 + i; // byte offset lcn * 512
            let at = lcn as usize * 512;
            img[at..at + 4].copy_from_slice(b"\x89PNG");
            let mut attrs = make_fn_attr(&format!("p{i}.png"), 5, 5);
            let run = [0x21, 1, (lcn & 0xFF) as u8, (lcn >> 8) as u8];
            attrs.extend_from_slice(&make_nonres_data(&run, 4));
            leftover(
                &mut img,
                old_mft + i as usize * 1024,
                30 + i,
                1,
                FLAG_IN_USE,
                &attrs,
            );
        }
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let never = AtomicBool::new(false);
        let (entries, _) = scan(&dev, FileSystemKind::Ntfs, &never, &mut |_| {}).unwrap();
        assert_eq!(entries.len(), 6);
        for e in &entries {
            let got = crate::core::recover::read_entry_bytes(dev.as_ref(), e, 16).unwrap();
            assert_eq!(got, b"\x89PNG", "{}", e.rel_path);
        }
    }
}
