use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::types::{
    EntrySource, FileCategory, FileHealth, FilePayload, FileSystemKind, RecoveredEntry, ScanEvent,
};

const ATTR_STANDARD_INFO: u32 = 0x10;
const ATTR_ATTRIBUTE_LIST: u32 = 0x20;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_INDEX_ALLOCATION: u32 = 0xA0;
const ATTR_END: u32 = 0xFFFF_FFFF;

const FLAG_IN_USE: u16 = 0x0001;
const FLAG_IS_DIR: u16 = 0x0002;
const FILE_NAME_DOS: u8 = 0x02;
const ATTR_FLAG_COMPRESSED: u16 = 0x00FF;
const FILE_NUMBER_ROOT: u64 = 5;

#[derive(Debug, Clone)]
pub struct NtfsVolumeInfo {
    pub sector_size: u64,
    pub cluster_size: u64,
    pub record_size: usize,
    pub total_clusters: u64,
    pub mft_start_lcn: u64,
    /// `$MFTMirr`: copy of the first MFT records, used when record 0 is damaged.
    pub mft_mirr_lcn: u64,
}

#[derive(Debug, Clone)]
struct CompactRecord {
    seq: u16,
    in_use: bool,
    is_dir: bool,
    name: String,
    parent_seg: u64,
    parent_seq: u16,
    modified_unix: i64,
    has_data: bool,
    /// Only the 8.3 DOS name (`REPORT~1.DOC`) was in this record; the long
    /// name may be in an extension record.
    dos_name_only: bool,
}

#[derive(Debug, Clone)]
struct DataStreamSpec {
    size: u64,
    resident: Option<Vec<u8>>,
    runs: Vec<(Option<u64>, u64)>,
    compressed: bool,
    compression_unit_clusters: u64,
    /// Where in the stream `runs` start: not 0 for a piece in an extension record.
    lowest_vcn: u64,
    /// Some of the pieces weren't found.
    missing: bool,
}

impl DataStreamSpec {
    /// Whether the clusters found can't hold all of the stream.
    fn is_cut(&self, cluster_size: u64) -> bool {
        let clusters = self.runs.iter().map(|r| r.1).fold(0, u64::saturating_add);
        self.resident.is_none()
            && (self.missing || clusters.saturating_mul(cluster_size) < self.size)
    }
}

/// Convert Windows 100-ns FILETIME since 1601-01-01 to Unix seconds.
pub fn filetime_to_unix(ft: u64) -> i64 {
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    if ft == 0 {
        return 0;
    }
    ((ft / 10_000_000) as i64).saturating_sub(EPOCH_DIFF_SECS)
}

/// How far apart the two-byte marks of an update sequence are: 512 bytes on
/// every volume, those on disks with 4096-byte sectors included.
const USA_STRIDE: usize = 512;

/// Apply NTFS Multi-Sector Update Sequence Array (USA) fixup in place.
pub fn apply_usa_fixup(buf: &mut [u8]) -> bool {
    fixup_with_signature(buf, b"FILE")
}

/// Update-sequence fixup for any multi-sector NTFS structure (`FILE`
/// records, `INDX` index blocks).
fn fixup_with_signature(buf: &mut [u8], sig: &[u8; 4]) -> bool {
    if buf.len() < USA_STRIDE || &buf[0..4] != sig {
        return false;
    }
    let usa_off = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    let usa_cnt = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if usa_cnt < 2 || (usa_off & 1) != 0 {
        return false;
    }
    let sectors = buf.len() / USA_STRIDE;
    if usa_cnt - 1 < sectors || usa_off + usa_cnt * 2 > USA_STRIDE {
        return false;
    }
    let sample = [buf[usa_off], buf[usa_off + 1]];
    for i in 0..sectors {
        let end_off = (i + 1) * USA_STRIDE - 2;
        if buf[end_off] != sample[0] || buf[end_off + 1] != sample[1] {
            return false;
        }
        let rep_off = usa_off + 2 + i * 2;
        buf[end_off] = buf[rep_off];
        buf[end_off + 1] = buf[rep_off + 1];
    }
    true
}

/// Parse NTFS variable-length signed/unsigned mapping pairs into `(Option<lcn>, cluster_count)`.
pub fn parse_dataruns(data: &[u8]) -> Vec<(Option<u64>, u64)> {
    let mut runs = Vec::new();
    let mut pos = 0usize;
    let mut cur_lcn: i64 = 0;

    while pos < data.len() {
        let header = data[pos];
        pos += 1;
        if header == 0 {
            break;
        }
        let len_size = (header & 0x0F) as usize;
        let off_size = ((header >> 4) & 0x0F) as usize;
        if len_size == 0 || len_size > 8 || off_size > 8 || pos + len_size + off_size > data.len() {
            break;
        }
        let mut count: u64 = 0;
        for i in 0..len_size {
            count |= (data[pos + i] as u64) << (8 * i);
        }
        pos += len_size;

        if off_size == 0 {
            runs.push((None, count));
        } else {
            let mut raw = [0u8; 8];
            let neg = (data[pos + off_size - 1] & 0x80) != 0;
            if neg {
                raw.fill(0xFF);
            }
            raw[..off_size].copy_from_slice(&data[pos..pos + off_size]);
            pos += off_size;
            let delta = i64::from_le_bytes(raw);
            cur_lcn = cur_lcn.saturating_add(delta);
            if cur_lcn < 0 {
                break;
            }
            runs.push((Some(cur_lcn as u64), count));
        }
    }
    runs
}

/// Parse NTFS `$Boot` sector metadata.
pub fn parse_boot_sector(boot: &[u8]) -> io::Result<NtfsVolumeInfo> {
    if boot.len() < 80 || &boot[3..11] != b"NTFS    " {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid NTFS boot sector signature",
        ));
    }
    let sector_size = u16::from_le_bytes([boot[11], boot[12]]) as u64;
    if !sector_size.is_power_of_two() || sector_size < 512 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid NTFS sector size",
        ));
    }
    // Sectors per cluster: 1..=128 directly, or 2^(256 - n) for larger clusters
    // (n = 0xF4..=0xFF up to 2 MB clusters). Anything else is a corrupt sector.
    let spc: u64 = match boot[13] {
        n @ 1..=128 if n.is_power_of_two() => u64::from(n),
        n @ 0xE0..=0xFF => 1u64 << (256 - u32::from(n)),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid NTFS sectors per cluster",
            ))
        }
    };
    let cluster_size = sector_size * spc;
    let total_sectors = u64::from_le_bytes(boot[40..48].try_into().unwrap());
    let total_clusters = total_sectors / spc.max(1);
    let mft_start_lcn = u64::from_le_bytes(boot[48..56].try_into().unwrap());
    let mft_mirr_lcn = u64::from_le_bytes(boot[56..64].try_into().unwrap());

    // Clusters per MFT record: positive = whole clusters, negative = 2^-n bytes.
    let cpr_raw = boot[64] as i8;
    let record_size: usize = if cpr_raw < 0 {
        let shift = u32::from(cpr_raw.unsigned_abs());
        if shift > 20 {
            0
        } else {
            1usize << shift
        }
    } else {
        (cpr_raw as u64).saturating_mul(cluster_size).min(1 << 20) as usize
    };
    if !(512..=16384).contains(&record_size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported MFT record size",
        ));
    }

    Ok(NtfsVolumeInfo {
        sector_size,
        cluster_size,
        record_size,
        total_clusters,
        mft_start_lcn,
        mft_mirr_lcn,
    })
}

fn read_runs_bytes(
    dev: &dyn BlockDevice,
    runs: &[(Option<u64>, u64)],
    unit_bytes: u64,
    offset: u64,
    len: usize,
) -> io::Result<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(len);
    let mut voff: u64 = 0;
    let end_off = offset.saturating_add(len as u64);

    for &(lcn_opt, count) in runs {
        let run_bytes = count.saturating_mul(unit_bytes);
        let run_end = voff.saturating_add(run_bytes);
        if run_end <= offset {
            voff = run_end;
            continue;
        }
        if voff >= end_off {
            break;
        }
        let start_in_run = offset.saturating_sub(voff);
        let end_in_run = end_off.min(run_end) - voff;
        let need = (end_in_run - start_in_run) as usize;

        match lcn_opt {
            None => {
                out.resize(out.len() + need, 0);
            }
            Some(lcn) => {
                let disk_off = lcn.saturating_mul(unit_bytes).saturating_add(start_in_run);
                let mut chunk = dev.read_at(disk_off, need)?;
                if chunk.len() < need {
                    chunk.resize(need, 0);
                }
                out.extend_from_slice(&chunk);
            }
        }
        voff = run_end;
    }
    Ok(out)
}

/// Parse lightweight metadata (`CompactRecord`) from an already-fixed-up MFT record buffer.
fn parse_compact_record(buf: &[u8]) -> Option<(u64, CompactRecord)> {
    if buf.len() < 48 || &buf[0..4] != b"FILE" {
        return None;
    }
    let seq = u16::from_le_bytes([buf[16], buf[17]]);
    let first_attr = u16::from_le_bytes([buf[20], buf[21]]) as usize;
    let flags = u16::from_le_bytes([buf[22], buf[23]]);
    let base_ref = u64::from_le_bytes(buf[32..40].try_into().ok()?) & 0x0000_FFFF_FFFF_FFFF;

    let in_use = (flags & FLAG_IN_USE) != 0;
    let is_dir = (flags & FLAG_IS_DIR) != 0;

    let mut off = first_attr;
    let mut best_name: Option<(u8, String, u64, u16)> = None;
    let mut modified_unix = 0i64;
    let mut has_data = false;

    while off + 16 <= buf.len() {
        let attr_type = u32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
        if attr_type == ATTR_END {
            break;
        }
        let rec_len = u32::from_le_bytes(buf[off + 4..off + 8].try_into().ok()?) as usize;
        if rec_len < 16 || off + rec_len > buf.len() {
            break;
        }
        let non_res = buf[off + 8];
        let name_len = buf[off + 9];

        if attr_type == ATTR_STANDARD_INFO && non_res == 0 && off + 24 <= buf.len() {
            let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as usize;
            let voff = u16::from_le_bytes(buf[off + 20..off + 22].try_into().ok()?) as usize;
            let abs = off + voff;
            if vlen >= 24 && abs + 24 <= off + rec_len {
                // $STANDARD_INFORMATION: +0 created, +8 content modified,
                // +16 MFT record changed (also bumped by the delete), +24 accessed.
                let modified = u64::from_le_bytes(buf[abs + 8..abs + 16].try_into().ok()?);
                modified_unix = filetime_to_unix(modified);
            }
        } else if attr_type == ATTR_FILE_NAME && non_res == 0 && off + 24 <= buf.len() {
            let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as usize;
            let voff = u16::from_le_bytes(buf[off + 20..off + 22].try_into().ok()?) as usize;
            let abs = off + voff;
            if vlen >= 66 && abs + 66 <= off + rec_len {
                let p_raw = u64::from_le_bytes(buf[abs..abs + 8].try_into().ok()?);
                let parent_seg = p_raw & 0x0000_FFFF_FFFF_FFFF;
                let parent_seq = u16::from_le_bytes([buf[abs + 6], buf[abs + 7]]);
                let fname_len = buf[abs + 64] as usize;
                let ns = buf[abs + 65];
                let byte_len = fname_len * 2;
                if abs + 66 + byte_len <= off + rec_len && fname_len > 0 {
                    let u16s: Vec<u16> = buf[abs + 66..abs + 66 + byte_len]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect();
                    let fname = String::from_utf16_lossy(&u16s);
                    if fname != "." && fname != ".." {
                        let rank = if ns == FILE_NAME_DOS { 2 } else { ns };
                        let replace = match &best_name {
                            None => true,
                            Some((cur_rank, _, _, _)) => {
                                rank < *cur_rank && *cur_rank == 2
                                    || (*cur_rank == 2 && ns != FILE_NAME_DOS)
                            }
                        };
                        if replace {
                            best_name = Some((
                                if ns == FILE_NAME_DOS { 2 } else { 0 },
                                fname,
                                parent_seg,
                                parent_seq,
                            ));
                        }
                    }
                }
            }
        } else if attr_type == ATTR_DATA && name_len == 0 {
            has_data = true;
        } else if attr_type == ATTR_ATTRIBUTE_LIST {
            // Extension records may hold the default $DATA stream.
            has_data = true;
        }

        off += rec_len;
    }

    let (rank, name, parent_seg, parent_seq) = best_name?;
    Some((
        base_ref,
        CompactRecord {
            seq,
            in_use,
            is_dir,
            name,
            parent_seg,
            parent_seq,
            modified_unix,
            has_data,
            dos_name_only: rank == 2,
        },
    ))
}

/// One non-resident `$DATA` attribute piece: (starting VCN, runs, data size,
/// compressed, compression unit in clusters).
type NonResidentSegment = (u64, Vec<(Option<u64>, u64)>, u64, bool, u64);

/// Extract the unnamed `$DATA` stream spec from an MFT record (and optional extension records).
///
/// `self_seg` is this record's own MFT number: an `$ATTRIBUTE_LIST` also lists the
/// attributes stored in the base record itself, and following that entry would add
/// the base record's runs a second time (duplicating the start of the file).
fn parse_unnamed_data_spec(
    buf: &[u8],
    self_seg: u64,
    total_clusters: u64,
    ext_reader: Option<&dyn Fn(u64) -> Option<Vec<u8>>>,
) -> Option<DataStreamSpec> {
    let first_attr = u16::from_le_bytes([buf[20], buf[21]]) as usize;
    let mut off = first_attr;
    // (starting VCN, runs, data size, compressed, compression unit clusters)
    let mut non_res_segments: Vec<NonResidentSegment> = Vec::new();
    let mut attr_list_entries: Vec<u64> = Vec::new();

    while off + 16 <= buf.len() {
        let attr_type = u32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
        if attr_type == ATTR_END {
            break;
        }
        let rec_len = u32::from_le_bytes(buf[off + 4..off + 8].try_into().ok()?) as usize;
        if rec_len < 16 || off + rec_len > buf.len() {
            break;
        }
        let non_res = buf[off + 8];
        let name_len = buf[off + 9];
        let attr_flags = u16::from_le_bytes([buf[off + 12], buf[off + 13]]);

        if attr_type == ATTR_DATA && name_len == 0 {
            if non_res == 0 && off + 24 <= buf.len() {
                let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as usize;
                let voff = u16::from_le_bytes(buf[off + 20..off + 22].try_into().ok()?) as usize;
                let abs = off + voff;
                if abs + vlen <= off + rec_len {
                    return Some(DataStreamSpec {
                        size: vlen as u64,
                        resident: Some(buf[abs..abs + vlen].to_vec()),
                        runs: Vec::new(),
                        compressed: false,
                        compression_unit_clusters: 0,
                        lowest_vcn: 0,
                        missing: false,
                    });
                }
            } else if non_res == 1 && off + 56 <= buf.len() {
                let lowest_vcn = u64::from_le_bytes(buf[off + 16..off + 24].try_into().ok()?);
                let mp_off = u16::from_le_bytes(buf[off + 32..off + 34].try_into().ok()?) as usize;
                let comp_unit = buf[off + 34];
                let data_size = u64::from_le_bytes(buf[off + 48..off + 56].try_into().ok()?);
                if mp_off < rec_len {
                    let runs = parse_dataruns(&buf[off + mp_off..off + rec_len]);
                    let valid = runs.iter().all(|&(lcn_opt, cnt)| {
                        cnt > 0
                            && lcn_opt.is_none_or(|lcn| lcn.saturating_add(cnt) <= total_clusters)
                    });
                    let compressed = (attr_flags & ATTR_FLAG_COMPRESSED) != 0 && comp_unit > 0;
                    if valid && (!compressed || comp_unit <= MAX_COMPRESSION_UNIT) {
                        let cu_clusters = if compressed { 1u64 << comp_unit } else { 0 };
                        non_res_segments.push((
                            lowest_vcn,
                            runs,
                            data_size,
                            compressed,
                            cu_clusters,
                        ));
                    }
                }
            }
        } else if attr_type == ATTR_ATTRIBUTE_LIST
            && non_res == 0
            && rec_len >= 24
            && ext_reader.is_some()
        {
            let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as usize;
            let voff = u16::from_le_bytes(buf[off + 20..off + 22].try_into().ok()?) as usize;
            let abs = off + voff;
            let mut p = abs;
            let end = (abs + vlen).min(off + rec_len);
            while p + 26 <= end {
                let entry_type = u32::from_le_bytes(buf[p..p + 4].try_into().ok()?);
                let entry_len = u16::from_le_bytes(buf[p + 4..p + 6].try_into().ok()?) as usize;
                let entry_name_len = buf[p + 6];
                if entry_len < 26 || p + entry_len > end {
                    break;
                }
                if entry_type == ATTR_DATA && entry_name_len == 0 {
                    let seg = u64::from_le_bytes(buf[p + 16..p + 24].try_into().ok()?)
                        & 0x0000_FFFF_FFFF_FFFF;
                    if seg != 0 && seg != self_seg && !attr_list_entries.contains(&seg) {
                        attr_list_entries.push(seg);
                    }
                }
                p += entry_len;
            }
        }
        off += rec_len;
    }

    let mut missing = false;
    if let Some(reader) = ext_reader {
        for ext_seg in attr_list_entries {
            // A freed extension record can be another file's by now.
            let ours = |b: &Vec<u8>| {
                let base = b
                    .get(32..40)
                    .map(|b| u64::from_le_bytes(b.try_into().unwrap()));
                base.is_some_and(|b| b & 0x0000_FFFF_FFFF_FFFF == self_seg)
            };
            let mut found = false;
            if let Some(ext_buf) = reader(ext_seg).filter(ours) {
                if let Some(ext_spec) =
                    parse_unnamed_data_spec(&ext_buf, ext_seg, total_clusters, None)
                {
                    if ext_spec.resident.is_some() && non_res_segments.is_empty() {
                        return Some(ext_spec);
                    }
                    if !ext_spec.runs.is_empty() {
                        found = true;
                        non_res_segments.push((
                            ext_spec.lowest_vcn,
                            ext_spec.runs,
                            ext_spec.size,
                            ext_spec.compressed,
                            ext_spec.compression_unit_clusters,
                        ));
                    }
                }
            }
            missing |= !found;
        }
    }

    if non_res_segments.is_empty() {
        return None;
    }

    non_res_segments.sort_by_key(|s| s.0);
    let size = non_res_segments[0].2;
    let compressed = non_res_segments[0].3;
    let cu_clusters = non_res_segments[0].4;
    let lowest_vcn = non_res_segments[0].0;
    let mut combined_runs = Vec::new();
    let mut vcn = if ext_reader.is_some() { 0 } else { lowest_vcn };
    for (start, runs, ..) in non_res_segments {
        if start < vcn {
            missing = true;
            continue;
        }
        if start > vcn {
            // What follows keeps its place in the file.
            combined_runs.push((None, start - vcn));
            missing = true;
        }
        vcn = runs.iter().fold(start, |v, r| v.saturating_add(r.1));
        combined_runs.extend(runs);
    }

    Some(DataStreamSpec {
        size,
        resident: None,
        runs: combined_runs,
        compressed,
        compression_unit_clusters: cu_clusters,
        lowest_vcn,
        missing,
    })
}

/// The biggest compression unit taken for real, as a power of two in clusters.
/// NTFS uses 4.
const MAX_COMPRESSION_UNIT: u8 = 8;
/// What a chunk of LZNT1 data unpacks to; only the last one can be shorter.
const LZNT1_CHUNK: usize = 4096;

/// Decompress a single NTFS LZNT1 compression unit.
pub fn lznt1_decompress(input: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(expected_len.min(1 << 20));
    let mut pos = 0usize;

    while pos + 2 <= input.len() && out.len() < expected_len {
        let header = u16::from_le_bytes([input[pos], input[pos + 1]]);
        pos += 2;
        if header == 0 {
            break;
        }
        let chunk_len = ((header & 0x0FFF) as usize) + 1;
        let is_compressed = (header & 0x8000) != 0;
        if pos + chunk_len > input.len() {
            break;
        }
        let chunk = &input[pos..pos + chunk_len];
        pos += chunk_len;
        // A short chunk stands for a full one that ends in zeros.
        out.resize(out.len().next_multiple_of(LZNT1_CHUNK), 0);

        if !is_compressed {
            out.extend_from_slice(chunk);
            continue;
        }

        let chunk_start = out.len();
        let chunk_end = expected_len.min(chunk_start + LZNT1_CHUNK);
        let mut cpos = 0usize;
        while cpos < chunk.len() && out.len() < chunk_end {
            let flags = chunk[cpos];
            cpos += 1;
            for bit in 0..8 {
                if cpos >= chunk.len() || out.len() >= chunk_end {
                    break;
                }
                if (flags & (1 << bit)) == 0 {
                    out.push(chunk[cpos]);
                    cpos += 1;
                } else {
                    if cpos + 2 > chunk.len() {
                        return None;
                    }
                    let token = u16::from_le_bytes([chunk[cpos], chunk[cpos + 1]]);
                    cpos += 2;
                    let rel_pos = out.len() - chunk_start;
                    let mut shift = 0u32;
                    let mut mask = rel_pos.saturating_sub(1);
                    while mask >= 0x10 {
                        mask >>= 1;
                        shift += 1;
                    }
                    let offset_shift = 12 - shift;
                    let len_mask = (1u16 << offset_shift) - 1;
                    let match_len = ((token & len_mask) as usize) + 3;
                    let match_off = ((token >> offset_shift) as usize) + 1;
                    // Chunks are packed on their own.
                    if match_off > rel_pos {
                        return None;
                    }
                    for _ in 0..match_len {
                        let b = out[out.len() - match_off];
                        out.push(b);
                        if out.len() >= chunk_end {
                            break;
                        }
                    }
                }
            }
        }
    }

    if out.len() > expected_len {
        out.truncate(expected_len);
    }
    Some(out)
}

/// Reconstruct relative path for a deleted NTFS MFT record, handling deleted parents (`seq + 1`).
/// Folder paths already built, by (directory record, expected sequence
/// number): the path and how many folders it has below the root.
type FolderCache = HashMap<(u64, u16), (String, usize)>;

/// `reconstruct_path` for many files: each folder's path is built once and
/// remembered, instead of walking up to the root again for every file in it.
/// Same result as `reconstruct_path`; the rare cases where its 64-level limit
/// or a folder loop decide the answer are handed to it.
fn reconstruct_path_cached(
    seg: u64,
    records: &HashMap<u64, CompactRecord>,
    cache: &mut FolderCache,
) -> String {
    // `reconstruct_path` follows at most 64 parents, so it reaches the root
    // (or a broken parent) only through at most 63 valid folders.
    const MAX_FOLDERS: usize = 63;
    let Some(rec) = records.get(&seg) else {
        return String::new();
    };
    // Bounded per worker: big volumes have hundreds of thousands of folders.
    if cache.len() > 50_000 {
        cache.clear();
    }
    let mut chain: Vec<(u64, u16)> = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(seg);
    let mut cur = (rec.parent_seg, rec.parent_seq);
    let (base, base_depth) = loop {
        if cur.0 == FILE_NUMBER_ROOT {
            break (String::new(), 0);
        }
        if let Some((p, depth)) = cache.get(&cur) {
            break (p.clone(), *depth);
        }
        if chain.len() > MAX_FOLDERS || !seen.insert(cur.0) {
            return reconstruct_path(seg, records); // too deep, or a loop
        }
        let Some(dir) = records.get(&cur.0) else {
            break ("_Orphaned".to_string(), 0);
        };
        let seq_ok = if dir.in_use {
            dir.seq == cur.1
        } else {
            dir.seq == cur.1 || dir.seq == cur.1.wrapping_add(1)
        };
        if !dir.is_dir || !seq_ok {
            break ("_Orphaned".to_string(), 0);
        }
        chain.push(cur);
        cur = (dir.parent_seg, dir.parent_seq);
    };
    if base_depth + chain.len() > MAX_FOLDERS {
        return reconstruct_path(seg, records);
    }
    let mut path = base;
    for (i, key) in chain.iter().rev().enumerate() {
        let name = &records[&key.0].name;
        path = if path.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", path, name)
        };
        cache.insert(*key, (path.clone(), base_depth + i + 1));
    }
    if path.is_empty() {
        rec.name.clone()
    } else {
        format!("{}/{}", path, rec.name)
    }
}

/// Full path of record `seg`, walking up its parents. See
/// [`reconstruct_path_cached`] for scanning many files.
fn reconstruct_path(seg: u64, records: &HashMap<u64, CompactRecord>) -> String {
    let Some(rec) = records.get(&seg) else {
        return String::new();
    };
    let mut parts = vec![rec.name.clone()];
    let mut cur = rec.parent_seg;
    let mut exp_seq = rec.parent_seq;
    let mut seen = HashSet::new();
    seen.insert(seg);

    for _ in 0..64 {
        if cur == FILE_NUMBER_ROOT {
            parts.reverse();
            return parts.join("/");
        }
        if !seen.insert(cur) {
            break;
        }
        let Some(parent) = records.get(&cur) else {
            break;
        };
        if !parent.is_dir {
            break;
        }
        let seq_ok = if parent.in_use {
            parent.seq == exp_seq
        } else {
            parent.seq == exp_seq || parent.seq == exp_seq.wrapping_add(1)
        };
        if !seq_ok {
            break;
        }
        parts.push(parent.name.clone());
        cur = parent.parent_seg;
        exp_seq = parent.parent_seq;
    }

    parts.push("_Orphaned".to_string());
    parts.reverse();
    parts.join("/")
}

/// Scan an NTFS volume/partition for recoverable deleted files.
/// Number of clusters in `runs` that the volume bitmap marks as in use.
/// For a deleted file any such cluster has been handed to another file.
pub(crate) fn allocated_clusters(bitmap: &[u8], runs: &[(Option<u64>, u64)]) -> u64 {
    let mut used = 0u64;
    for &(lcn, count) in runs {
        let Some(start) = lcn else { continue };
        for c in start..start.saturating_add(count) {
            let Some(&byte) = bitmap.get((c / 8) as usize) else {
                break;
            };
            used += u64::from((byte >> (c % 8)) & 1);
        }
    }
    used
}

/// Loads `$Bitmap` (MFT record 6): one bit per cluster, set when in use.
fn read_volume_bitmap(
    dev: &dyn BlockDevice,
    mft_runs: &[(Option<u64>, u64)],
    info: &NtfsVolumeInfo,
) -> Option<Vec<u8>> {
    let mut rec = read_runs_bytes(
        dev,
        mft_runs,
        info.cluster_size,
        6 * info.record_size as u64,
        info.record_size,
    )
    .ok()?;
    if !apply_usa_fixup(&mut rec) {
        return None;
    }
    let spec = parse_unnamed_data_spec(&rec, 6, info.total_clusters, None)?;
    if let Some(inline) = spec.resident {
        return Some(inline);
    }
    // One bit per cluster, and no more clusters than sectors on the device.
    let clusters = info.total_clusters.min(dev.total_size() / 512 + 1);
    let len = spec.size.min(clusters / 8 + 8) as usize;
    let bytes = read_runs_bytes(dev, &spec.runs, info.cluster_size, 0, len).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

/// Cluster size and `$Bitmap` (bit `n` = cluster `n` in use) of an NTFS
/// volume, for a deep scan limited to free space.
pub(crate) fn volume_allocation(dev: &dyn BlockDevice) -> Option<(u64, Vec<u8>)> {
    let (boot, _) = crate::core::device::read_boot_sector(dev, FileSystemKind::Ntfs, &|b| {
        parse_boot_sector(b).is_ok()
    })
    .ok()?;
    let info = parse_boot_sector(&boot).ok()?;
    let (_, spec) = read_mft_record0(dev, &info, info.mft_start_lcn)
        .or_else(|| read_mft_record0(dev, &info, info.mft_mirr_lcn))?;
    let bitmap = read_volume_bitmap(dev, &spec.runs, &info)?;
    Some((info.cluster_size, bitmap))
}

/// Scan an NTFS volume for deleted files.
pub fn scan_ntfs(
    dev: &Arc<dyn BlockDevice>,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_ntfs_ex(dev, false, cancel, progress_cb)
}

/// Reads `$MFT` record 0 at `lcn` and returns it with the `$MFT` data stream.
fn read_mft_record0(
    dev: &dyn BlockDevice,
    info: &NtfsVolumeInfo,
    lcn: u64,
) -> Option<(Vec<u8>, DataStreamSpec)> {
    let mut rec = dev
        .read_at(lcn.saturating_mul(info.cluster_size), info.record_size)
        .ok()?;
    if !apply_usa_fixup(&mut rec) {
        return None;
    }
    let spec = parse_unnamed_data_spec(&rec, 0, info.total_clusters, None)?;
    (!spec.runs.is_empty()).then_some((rec, spec))
}

/// Adds the runs of the `$MFT` pieces that record 0 lists in its
/// `$ATTRIBUTE_LIST` (heavily fragmented volumes).
fn extend_mft_runs(
    dev: &dyn BlockDevice,
    info: &NtfsVolumeInfo,
    mft0: &[u8],
    mft_runs: &mut Vec<(Option<u64>, u64)>,
) {
    let first_attr = u16::from_le_bytes([mft0[20], mft0[21]]) as usize;
    let mut off = first_attr;
    let mut extra_mft_segs = Vec::new();
    while off + 16 <= mft0.len() {
        let attr_type = u32::from_le_bytes(mft0[off..off + 4].try_into().unwrap());
        if attr_type == ATTR_END {
            break;
        }
        let rec_len = u32::from_le_bytes(mft0[off + 4..off + 8].try_into().unwrap()) as usize;
        if rec_len < 16 || off + rec_len > mft0.len() {
            break;
        }
        if attr_type == ATTR_ATTRIBUTE_LIST && mft0[off + 8] == 0 && rec_len >= 24 {
            let vlen = u32::from_le_bytes(mft0[off + 16..off + 20].try_into().unwrap()) as usize;
            let voff = u16::from_le_bytes(mft0[off + 20..off + 22].try_into().unwrap()) as usize;
            let mut p = off + voff;
            let end = (p + vlen).min(off + rec_len);
            while p + 26 <= end {
                let etype = u32::from_le_bytes(mft0[p..p + 4].try_into().unwrap());
                let elen = u16::from_le_bytes(mft0[p + 4..p + 6].try_into().unwrap()) as usize;
                if elen < 26 || p + elen > end {
                    break;
                }
                if etype == ATTR_DATA {
                    let s = u64::from_le_bytes(mft0[p + 16..p + 24].try_into().unwrap())
                        & 0x0000_FFFF_FFFF_FFFF;
                    if s != 0 && !extra_mft_segs.contains(&s) {
                        extra_mft_segs.push(s);
                    }
                }
                p += elen;
            }
        }
        off += rec_len;
    }
    for s in extra_mft_segs {
        let byte_off = s * info.record_size as u64;
        if let Ok(mut ext_buf) =
            read_runs_bytes(dev, mft_runs, info.cluster_size, byte_off, info.record_size)
        {
            if apply_usa_fixup(&mut ext_buf) {
                if let Some(ext_spec) =
                    parse_unnamed_data_spec(&ext_buf, s, info.total_clusters, None)
                {
                    mft_runs.extend(ext_spec.runs);
                }
            }
        }
    }
}

/// Scan an NTFS volume. With `include_existing`, files that are not deleted are
/// listed too (for lost / damaged partitions). A damaged boot sector or `$MFT`
/// record 0 is read from its backup (last sector / `$MFTMirr`), and then
/// existing files are always listed: such a volume no longer opens in Windows.
pub fn scan_ntfs_ex(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    scan_ntfs_full(dev, include_existing, false, cancel, progress_cb)
}

/// [`scan_ntfs_ex`] that with `index_names` also lists files known only from
/// leftovers in folder indexes (see [`index_remnants`]).
pub fn scan_ntfs_full(
    dev: &Arc<dyn BlockDevice>,
    include_existing: bool,
    index_names: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> io::Result<(Vec<RecoveredEntry>, Vec<String>)> {
    let mut warnings = Vec::new();
    let mut include_existing = include_existing;
    let (boot, boot_from_backup) =
        crate::core::device::read_boot_sector(dev.as_ref(), FileSystemKind::Ntfs, &|b| {
            parse_boot_sector(b).is_ok()
        })?;
    let info = parse_boot_sector(&boot)?;
    if boot_from_backup {
        warnings.push(
            "NTFS boot sector is damaged; used its backup copy at the end of the volume."
                .to_string(),
        );
        include_existing = true;
    }

    let (mft0, mft_spec) = match read_mft_record0(dev.as_ref(), &info, info.mft_start_lcn) {
        Some(found) => found,
        None => {
            let mirror =
                read_mft_record0(dev.as_ref(), &info, info.mft_mirr_lcn).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Cannot locate $MFT $DATA runs")
                })?;
            warnings.push(
                "$MFT record 0 is damaged; located the MFT through its mirror ($MFTMirr)."
                    .to_string(),
            );
            include_existing = true;
            mirror
        }
    };
    let mut mft_runs = mft_spec.runs;
    // A damaged size, or runs that are mostly hole, would have it read on forever.
    let mft_size = mft_spec.size.min(dev.total_size());

    extend_mft_runs(dev.as_ref(), &info, &mft0, &mut mft_runs);

    let total_segments = mft_size / info.record_size as u64;
    let mut records: HashMap<u64, CompactRecord> =
        HashMap::with_capacity((total_segments as usize).min(2_000_000));
    let mut candidates: Vec<u64> = Vec::new();
    let mut long_names: HashMap<u64, CompactRecord> = HashMap::new();

    // MFT pass: one thread reads the $MFT front to back in 2 MB batches (keeps
    // HDD access sequential), worker threads fix up and parse the records.
    let batch_records = 2048usize;
    let batch_bytes = batch_records * info.record_size;
    let workers = scan_workers();
    let read_error: std::sync::Mutex<Option<io::Error>> = std::sync::Mutex::new(None);
    {
        let (batch_tx, batch_rx) = std::sync::mpsc::sync_channel::<(u64, Vec<u8>)>(workers);
        let batch_rx = std::sync::Mutex::new(batch_rx);
        // Bounded too: parsed batches must not pile up if merging falls behind.
        let (out_tx, out_rx) =
            std::sync::mpsc::sync_channel::<(usize, Vec<ParsedRecord>)>(workers * 2);
        let (dev_ref, mft_runs_ref, info_ref, read_error_ref) =
            (dev.as_ref(), &mft_runs, &info, &read_error);
        std::thread::scope(|s| {
            s.spawn(move || {
                crate::core::background_priority();
                let mut seg = 0u64;
                while seg < total_segments && !cancel.load(Ordering::Relaxed) {
                    let byte_off = seg * info_ref.record_size as u64;
                    let to_read = batch_bytes.min((mft_size - byte_off) as usize);
                    match read_runs_bytes(
                        dev_ref,
                        mft_runs_ref,
                        info_ref.cluster_size,
                        byte_off,
                        to_read,
                    ) {
                        Ok(chunk) => {
                            let count = chunk.len() / info_ref.record_size;
                            // Empty, or the $MFT runs end inside a record.
                            if count == 0 || batch_tx.send((seg, chunk)).is_err() {
                                break;
                            }
                            seg += count as u64;
                        }
                        Err(e) => {
                            *read_error_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
                            break;
                        }
                    }
                }
            });
            for _ in 0..workers {
                let (batch_rx, out_tx) = (&batch_rx, out_tx.clone());
                s.spawn(move || {
                    crate::core::background_priority();
                    loop {
                        let msg = batch_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .recv();
                        let Ok((seg, chunk)) = msg else { break };
                        let parsed = parse_mft_batch(&chunk, seg, info_ref);
                        let count = chunk.len() / info_ref.record_size;
                        if out_tx.send((count, parsed)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(out_tx);

            let mut done = 0u64;
            let mut last_report = 0u64;
            for (count, parsed) in out_rx {
                for (cur_seg, base_ref, compact) in parsed {
                    if base_ref != 0 {
                        // A file with many attributes keeps its long name in an
                        // extension record and only the 8.3 name in the base one.
                        if !compact.dos_name_only {
                            long_names.insert(base_ref, compact);
                        }
                        continue;
                    }
                    // Records 0-15 are NTFS's own metadata ($MFT, $Bitmap, ...).
                    let wanted = (!compact.in_use || (include_existing && cur_seg >= 16))
                        && !compact.is_dir
                        && compact.has_data;
                    if wanted {
                        candidates.push(cur_seg);
                    }
                    records.insert(cur_seg, compact);
                }
                done += count as u64;
                if done - last_report >= 65536 || done >= total_segments {
                    last_report = done;
                    let frac = (done as f32 / total_segments.max(1) as f32) * 0.6;
                    progress_cb(ScanEvent::Progress {
                        stage: "MFT".to_string(),
                        fraction: frac,
                        found_count: candidates.len(),
                        detail: format!("{}/{}", done, total_segments),
                    });
                }
            }
        });
    }
    if let Some(e) = read_error
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(e);
    }
    // Workers finish batches out of order; keep results in record order.
    candidates.sort_unstable();

    for (base, ext) in long_names {
        if let Some(r) = records.get_mut(&base).filter(|r| r.dos_name_only) {
            r.name = ext.name;
            r.parent_seg = ext.parent_seg;
            r.parent_seq = ext.parent_seq;
            r.dos_name_only = false;
        }
    }

    // Cluster allocation map; without it files can only be judged by their first 4 KB.
    let bitmap = read_volume_bitmap(dev.as_ref(), &mft_runs, &info);
    if bitmap.is_none() {
        warnings.push(
            "NTFS scan note: $Bitmap unreadable, overwritten files cannot be detected".to_string(),
        );
    }

    let read_mft_seg = |s: u64| -> Option<Vec<u8>> {
        let off = s * info.record_size as u64;
        let mut buf = read_runs_bytes(
            dev.as_ref(),
            &mft_runs,
            info.cluster_size,
            off,
            info.record_size,
        )
        .ok()?;
        if apply_usa_fixup(&mut buf) {
            Some(buf)
        } else {
            None
        }
    };

    let max_sane_size = dev
        .total_size()
        .max(info.total_clusters.saturating_mul(info.cluster_size));
    let total_cands = candidates.len();

    // Each candidate needs its path rebuilt and (when deleted) its first 4 KB
    // peeked: independent work, spread over threads in chunks. Chunks are put
    // back in order so the result matches a serial scan.
    const CHUNK: usize = 512;
    let next_chunk = std::sync::atomic::AtomicUsize::new(0);
    let finished = std::sync::atomic::AtomicUsize::new(0);
    let mut chunks: Vec<(usize, Vec<RecoveredEntry>)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let (next_chunk, finished, candidates, records, bitmap, read_mft_seg) = (
                    &next_chunk,
                    &finished,
                    &candidates,
                    &records,
                    &bitmap,
                    &read_mft_seg,
                );
                let dev = dev.as_ref();
                let info = &info;
                s.spawn(move || {
                    crate::core::background_priority();
                    let mut out = Vec::new();
                    let mut folders = FolderCache::new();
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let c = next_chunk.fetch_add(1, Ordering::Relaxed);
                        let start = c * CHUNK;
                        if start >= candidates.len() {
                            break;
                        }
                        let part = &candidates[start..(start + CHUNK).min(candidates.len())];
                        let n = part.len();
                        let built: Vec<RecoveredEntry> = part
                            .iter()
                            .filter_map(|&s_id| {
                                build_entry(
                                    dev,
                                    info,
                                    s_id,
                                    records,
                                    &mut folders,
                                    bitmap.as_deref(),
                                    read_mft_seg,
                                    max_sane_size,
                                )
                            })
                            .collect();
                        finished.fetch_add(n, Ordering::Relaxed);
                        out.push((c, built));
                    }
                    out
                })
            })
            .collect();

        let report = |cb: &mut dyn FnMut(ScanEvent)| {
            let done = finished.load(Ordering::Relaxed);
            cb(ScanEvent::Progress {
                stage: "NTFS Tree".to_string(),
                fraction: 0.6 + (done as f32 / total_cands.max(1) as f32) * 0.4,
                found_count: done,
                detail: format!("{}/{}", done, total_cands),
            });
        };
        while !handles.iter().all(|h| h.is_finished()) {
            report(progress_cb);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        report(progress_cb);
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    chunks.sort_unstable_by_key(|(c, _)| *c);
    let mut entries: Vec<RecoveredEntry> = chunks.into_iter().flat_map(|(_, e)| e).collect();

    if index_names && !cancel.load(Ordering::Relaxed) {
        let (mut names, mut hidden) = index_remnants(
            dev.as_ref(),
            &info,
            &records,
            &read_mft_seg,
            workers,
            cancel,
            progress_cb,
        );
        hidden += drop_name_only_with_live_twin(&mut names, &entries);
        if !names.is_empty() || hidden > 0 {
            warnings.push(format!(
                "Name-only entries from folder indexes: {} shown, {} hidden (system/cache files) (their data is gone)",
                names.len(),
                hidden
            ));
        }
        entries.extend(names);
    }

    if entries.is_empty() {
        warnings.push("No deleted $MFT records with intact data streams were found.".to_string());
    }

    Ok((entries, warnings))
}

/// Records parsed from one batch: (record number, base record reference, metadata).
type ParsedRecord = (u64, u64, CompactRecord);

fn parse_mft_batch(chunk: &[u8], first_seg: u64, info: &NtfsVolumeInfo) -> Vec<ParsedRecord> {
    chunk
        .chunks_exact(info.record_size)
        .enumerate()
        .filter_map(|(i, raw)| {
            let mut rec = raw.to_vec();
            if !apply_usa_fixup(&mut rec) {
                return None;
            }
            let (base_ref, compact) = parse_compact_record(&rec)?;
            Some((first_seg + i as u64, base_ref, compact))
        })
        .collect()
}

/// Threads for the NTFS scan: one is left for the UI.
fn scan_workers() -> usize {
    crate::core::worker_threads(8)
}

/// The listing entry for candidate record `s_id`, or `None` when it has no
/// usable data stream or path.
#[allow(clippy::too_many_arguments)]
fn build_entry(
    dev: &dyn BlockDevice,
    info: &NtfsVolumeInfo,
    s_id: u64,
    records: &HashMap<u64, CompactRecord>,
    folders: &mut FolderCache,
    bitmap: Option<&[u8]>,
    read_mft_seg: &(dyn Fn(u64) -> Option<Vec<u8>> + Sync),
    max_sane_size: u64,
) -> Option<RecoveredEntry> {
    let rec_buf = read_mft_seg(s_id)?;
    let spec = parse_unnamed_data_spec(&rec_buf, s_id, info.total_clusters, Some(read_mft_seg))?;
    if spec.size > max_sane_size {
        return None;
    }

    let rel_path = reconstruct_path_cached(s_id, records, folders);
    if rel_path.is_empty() {
        return None;
    }
    let meta = &records[&s_id];
    if meta.in_use && rel_path.starts_with("$Extend/") {
        return None; // change journal, quotas, ... (metadata, not user files)
    }
    let ext = rel_path
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| !e.contains('/'))
        .unwrap_or("")
        .to_ascii_lowercase();
    let cut = spec.is_cut(info.cluster_size);
    let (health, payload) = if spec.size == 0 {
        (FileHealth::ZeroByte, FilePayload::Empty)
    } else if meta.in_use {
        // A live file owns its clusters: no reuse / TRIM guessing needed.
        let payload = match spec.resident {
            Some(inline) => FilePayload::Inline(inline),
            None => FilePayload::Extents {
                runs: spec.runs,
                unit_bytes: info.cluster_size,
                file_size: spec.size,
                compressed: spec.compressed,
                compression_unit_bytes: spec.compression_unit_clusters * info.cluster_size,
            },
        };
        let health = if cut {
            FileHealth::PartialOrCorrupted
        } else {
            FileHealth::Existing
        };
        (health, payload)
    } else if let Some(inline) = spec.resident {
        let h = if inline.iter().all(|&b| b == 0) {
            FileHealth::LikelyTrimmedZero
        } else {
            FileHealth::Resident
        };
        (h, FilePayload::Inline(inline))
    } else {
        // Fast 4 KB header check to detect SSD TRIM-zeroed files upfront
        let health = if spec.runs.is_empty() {
            FileHealth::PartialOrCorrupted
        } else {
            let peek_len = (spec.size as usize).min(4096);
            let first_bytes = if spec.compressed {
                Vec::new()
            } else {
                read_runs_bytes(dev, &spec.runs, info.cluster_size, 0, peek_len).unwrap_or_default()
            };
            let reused = bitmap.is_some_and(|bm| allocated_clusters(bm, &spec.runs) > 0);
            if reused {
                FileHealth::Overwritten
            } else if !spec.compressed
                && !first_bytes.is_empty()
                && first_bytes.iter().all(|&b| b == 0)
            {
                FileHealth::LikelyTrimmedZero
            } else if cut {
                FileHealth::PartialOrCorrupted
            } else {
                FileHealth::Intact
            }
        };
        (
            health,
            FilePayload::Extents {
                runs: spec.runs,
                unit_bytes: info.cluster_size,
                file_size: spec.size,
                compressed: spec.compressed,
                compression_unit_bytes: spec.compression_unit_clusters * info.cluster_size,
            },
        )
    };

    Some(RecoveredEntry {
        id: s_id,
        rel_path,
        category: FileCategory::from_ext(&ext),
        ext,
        size: spec.size,
        modified_unix: meta.modified_unix,
        fs_kind: FileSystemKind::Ntfs,
        health,
        source: EntrySource::Mft(s_id),
        payload,
    })
}

/// Runs of a directory record's `$I30` index allocation (where the B-tree
/// blocks of a folder's file list live), when they are in the base record.
fn index_allocation_runs(rec: &[u8], total_clusters: u64) -> Option<Vec<(Option<u64>, u64)>> {
    let mut off = u16::from_le_bytes([rec[20], rec[21]]) as usize;
    while off + 16 <= rec.len() {
        let kind = u32::from_le_bytes(rec[off..off + 4].try_into().ok()?);
        if kind == ATTR_END {
            break;
        }
        let len = u32::from_le_bytes(rec[off + 4..off + 8].try_into().ok()?) as usize;
        if len < 16 || off + len > rec.len() {
            break;
        }
        if kind == ATTR_INDEX_ALLOCATION && rec[off + 8] == 1 && off + 64 <= rec.len() {
            let name_len = rec[off + 9] as usize;
            let name_off = u16::from_le_bytes([rec[off + 10], rec[off + 11]]) as usize;
            let name: Vec<u16> = rec
                .get(off + name_off..off + name_off + name_len * 2)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            if String::from_utf16_lossy(&name) == "$I30" {
                let mp = u16::from_le_bytes([rec[off + 32], rec[off + 33]]) as usize;
                let runs = parse_dataruns(rec.get(off + mp..off + len)?);
                let sane = runs
                    .iter()
                    .all(|&(l, n)| l.is_none_or(|l| l.saturating_add(n) <= total_clusters));
                return sane.then_some(runs);
            }
        }
        off += len;
    }
    None
}

/// A file name found in the unused part ("slack") of an index block.
#[derive(Debug, Clone, PartialEq)]
struct SlackName {
    file_seg: u64,
    name: String,
    size: u64,
    modified_unix: i64,
    /// Where the leftover name was found.
    source: EntrySource,
}

/// `$FILE_NAME` attribute flag of a folder's name.
const FILE_ATTR_DIRECTORY: u32 = 0x1000_0000;

/// Index entries left in the slack of one `INDX` block of folder `dir_seg`:
/// a `$FILE_NAME` key whose parent is this folder, found at any 8-byte step
/// past the block's used length. The parent check is what keeps random bytes
/// out. DOS 8.3 names are skipped (the long name is in its own entry), and so
/// are folders (their `$FILE_NAME` flags say so): only files are listed.
fn slack_names(block: &[u8], dir_seg: u64) -> Vec<SlackName> {
    let mut out = Vec::new();
    if block.len() < 0x28 || &block[0..4] != b"INDX" {
        return out;
    }
    let u32_at = |o: usize| u32::from_le_bytes(block[o..o + 4].try_into().unwrap()) as usize;
    let used_end = 0x18 + u32_at(0x1C);
    let alloc_end = (0x18 + u32_at(0x20)).min(block.len());
    let mut p = used_end.div_ceil(8) * 8;
    while p + 16 + 66 <= alloc_end {
        let k = p + 16;
        let parent = u64::from_le_bytes(block[k..k + 8].try_into().unwrap()) & 0xFFFF_FFFF_FFFF;
        let name_len = block[k + 64] as usize;
        let ns = block[k + 65];
        let attrs = u32::from_le_bytes(block[k + 56..k + 60].try_into().unwrap());
        if parent == dir_seg
            && attrs & FILE_ATTR_DIRECTORY == 0
            && name_len > 0
            && ns <= 3
            && ns != FILE_NAME_DOS
            && k + 66 + name_len * 2 <= alloc_end
        {
            let units: Vec<u16> = block[k + 66..k + 66 + name_len * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let printable = units
                .iter()
                .all(|&u| u >= 0x20 && !(0xFFFE..=0xFFFF).contains(&u));
            let modified = filetime_to_unix(u64::from_le_bytes(
                block[k + 16..k + 24].try_into().unwrap(),
            ));
            if printable && modified > 0 {
                // A zeroed file reference (record 0 is `$MFT`, never a user
                // file) means the link to the record was lost: stays 0.
                let file_ref = u64::from_le_bytes(block[p..p + 8].try_into().unwrap());
                out.push(SlackName {
                    file_seg: file_ref & 0xFFFF_FFFF_FFFF,
                    name: String::from_utf16_lossy(&units),
                    size: u64::from_le_bytes(block[k + 48..k + 56].try_into().unwrap()),
                    modified_unix: modified,
                    source: EntrySource::Index(file_ref & 0xFFFF_FFFF_FFFF),
                });
            }
        }
        p += 8;
    }
    out
}

/// Files known only from folder indexes: when a file is deleted its entry is
/// cut out of the folder's index, but the bytes often stay in the block's
/// unused tail. Listed when their MFT record now belongs to another file (or
/// is gone): the data cannot be recovered, but the name, size and date show
/// that the file existed. Reads every live folder's index blocks, so it is
/// an option.
///
/// Most leftovers are noise (browser caches, temp files, system folders, files
/// an app rewrote under the same name): those are not returned, only counted.
/// Returns the entries and how many were hidden.
fn index_remnants(
    dev: &dyn BlockDevice,
    info: &NtfsVolumeInfo,
    records: &HashMap<u64, CompactRecord>,
    read_mft_seg: &(dyn Fn(u64) -> Option<Vec<u8>> + Sync),
    workers: usize,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(ScanEvent),
) -> (Vec<RecoveredEntry>, usize) {
    // Index blocks of one folder read at most (a huge folder's index is
    // still far below this).
    const MAX_INDEX_BYTES: u64 = 64 << 20;
    let dirs: Vec<u64> = {
        let mut d: Vec<u64> = records
            .iter()
            .filter(|(_, r)| r.is_dir && r.in_use)
            .map(|(&s, _)| s)
            .collect();
        // The root folder's record is named "." and so isn't in `records`.
        d.push(FILE_NUMBER_ROOT);
        d.sort_unstable();
        d.dedup();
        d
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let mut found: Vec<(u64, SlackName)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let (dirs, next, done) = (&dirs, &next, &done);
                s.spawn(move || {
                    crate::core::background_priority();
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= dirs.len() || cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let dir = dirs[i];
                        done.fetch_add(1, Ordering::Relaxed);
                        let Some(rec) = read_mft_seg(dir) else {
                            continue;
                        };
                        let Some(runs) = index_allocation_runs(&rec, info.total_clusters) else {
                            continue;
                        };
                        let clusters = runs.iter().map(|r| r.1).fold(0, u64::saturating_add);
                        let len = clusters.saturating_mul(info.cluster_size);
                        let len = len.min(MAX_INDEX_BYTES) as usize;
                        let Ok(mut alloc) = read_runs_bytes(dev, &runs, info.cluster_size, 0, len)
                        else {
                            continue;
                        };
                        // Index blocks are 4 KB on every NTFS version in use.
                        for block in alloc.as_chunks_mut::<4096>().0 {
                            if fixup_with_signature(block, b"INDX") {
                                out.extend(slack_names(block, dir).into_iter().map(|n| (dir, n)));
                            }
                        }
                    }
                    out
                })
            })
            .collect();
        while !handles.iter().all(|h| h.is_finished()) {
            let d = done.load(Ordering::Relaxed);
            progress_cb(ScanEvent::Progress {
                stage: "NTFS Index".to_string(),
                fraction: d as f32 / dirs.len().max(1) as f32,
                found_count: d,
                detail: format!("{}/{}", d, dirs.len()),
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    found.extend(journal::names(
        dev,
        info,
        records,
        read_mft_seg,
        cancel,
        progress_cb,
    ));

    // Names a live file now carries in the same folder: the name was only
    // moved or rewritten, nothing was lost.
    let live_names = {
        let wanted: HashSet<u64> = found.iter().map(|(d, _)| *d).collect();
        let mut by_dir: HashMap<u64, HashSet<String>> = HashMap::new();
        for r in records.values().filter(|r| r.in_use && !r.dos_name_only) {
            if wanted.contains(&r.parent_seg) {
                by_dir
                    .entry(r.parent_seg)
                    .or_default()
                    .insert(r.name.to_lowercase());
            }
        }
        by_dir
    };

    let mut seen = HashSet::new();
    let mut folders = FolderCache::new();
    let mut out = Vec::new();
    let mut hidden = 0usize;
    for (dir, n) in found {
        // Same file still described by its MFT record (live, or deleted and
        // already listed by the normal scan): nothing new to show.
        if records
            .get(&n.file_seg)
            .is_some_and(|r| r.name.eq_ignore_ascii_case(&n.name) && r.parent_seg == dir)
        {
            continue;
        }
        if !seen.insert((dir, n.name.to_lowercase())) {
            continue;
        }
        let rel_path = if dir == FILE_NUMBER_ROOT {
            n.name.clone()
        } else {
            let folder = reconstruct_path_cached(dir, records, &mut folders);
            if folder.is_empty() || folder.starts_with("$Extend") {
                continue;
            }
            format!("{}/{}", folder, n.name)
        };
        let ext = n
            .name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let entry = RecoveredEntry {
            id: 3_000_000_000_000 + out.len() as u64,
            rel_path,
            category: FileCategory::from_ext(&ext),
            ext,
            size: n.size,
            modified_unix: n.modified_unix,
            fs_kind: FileSystemKind::Ntfs,
            health: FileHealth::NameOnly,
            source: n.source,
            payload: FilePayload::Empty,
        };
        let rewritten = live_names
            .get(&dir)
            .is_some_and(|names| names.contains(&n.name.to_lowercase()));
        if rewritten || crate::core::shadow::is_name_only_noise(&entry) {
            hidden += 1;
            continue;
        }
        out.push(entry);
    }
    (out, hidden)
}

/// Drops name-only entries whose path a live file of the same scan has (the
/// name was just moved or rewritten). Returns how many were dropped.
fn drop_name_only_with_live_twin(
    names: &mut Vec<RecoveredEntry>,
    scanned: &[RecoveredEntry],
) -> usize {
    let live: HashSet<String> = scanned
        .iter()
        .filter(|e| e.health == FileHealth::Existing)
        .map(|e| e.rel_path.to_lowercase())
        .collect();
    if live.is_empty() {
        return 0;
    }
    let before = names.len();
    names.retain(|e| !live.contains(&e.rel_path.to_lowercase()));
    before - names.len()
}

mod journal;
pub mod old_records;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) struct MemDevice(pub(super) Vec<u8>);
    impl BlockDevice for MemDevice {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let off = offset as usize;
            if off >= self.0.len() {
                return Ok(Vec::new());
            }
            let end = (off + len).min(self.0.len());
            Ok(self.0[off..end].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.0.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    fn set_usa(rec: &mut [u8], seq_val: u16) {
        let usa_off = 48usize;
        rec[4..6].copy_from_slice(&(usa_off as u16).to_le_bytes());
        rec[6..8].copy_from_slice(&3u16.to_le_bytes());
        rec[usa_off..usa_off + 2].copy_from_slice(&seq_val.to_le_bytes());
        let end1 = [rec[510], rec[511]];
        let end2 = [rec[1022], rec[1023]];
        rec[usa_off + 2..usa_off + 4].copy_from_slice(&end1);
        rec[usa_off + 4..usa_off + 6].copy_from_slice(&end2);
        rec[510..512].copy_from_slice(&seq_val.to_le_bytes());
        rec[1022..1024].copy_from_slice(&seq_val.to_le_bytes());
    }

    pub(super) fn make_mft_record(seq: u16, flags: u16, attrs: &[u8]) -> Vec<u8> {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        rec[16..18].copy_from_slice(&seq.to_le_bytes());
        let first_attr = 56u16;
        rec[20..22].copy_from_slice(&first_attr.to_le_bytes());
        rec[22..24].copy_from_slice(&flags.to_le_bytes());
        let end_off = first_attr as usize + attrs.len();
        rec[first_attr as usize..end_off].copy_from_slice(attrs);
        rec[end_off..end_off + 4].copy_from_slice(&ATTR_END.to_le_bytes());
        set_usa(&mut rec, 1);
        rec
    }

    pub(super) fn make_res_attr(attr_type: u32, payload: &[u8]) -> Vec<u8> {
        let header_len = 24usize;
        let total = (header_len + payload.len() + 7) & !7;
        let mut out = vec![0u8; total];
        out[0..4].copy_from_slice(&attr_type.to_le_bytes());
        out[4..8].copy_from_slice(&(total as u32).to_le_bytes());
        out[8] = 0;
        out[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        out[20..22].copy_from_slice(&(header_len as u16).to_le_bytes());
        out[header_len..header_len + payload.len()].copy_from_slice(payload);
        out
    }

    pub(super) fn make_fn_attr(name: &str, parent_seg: u64, parent_seq: u16) -> Vec<u8> {
        let u16s: Vec<u16> = name.encode_utf16().collect();
        let mut body = vec![0u8; 66 + u16s.len() * 2];
        let p_ref = (parent_seg & 0x0000_FFFF_FFFF_FFFF) | ((parent_seq as u64) << 48);
        body[0..8].copy_from_slice(&p_ref.to_le_bytes());
        body[64] = u16s.len() as u8;
        body[65] = 1; // Win32
        for (i, c) in u16s.iter().enumerate() {
            body[66 + i * 2..66 + i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        make_res_attr(ATTR_FILE_NAME, &body)
    }

    pub(super) fn make_nonres_data(runs_bytes: &[u8], file_size: u64) -> Vec<u8> {
        let mp_off = 64usize;
        let total = (mp_off + runs_bytes.len() + 1 + 7) & !7;
        let mut out = vec![0u8; total];
        out[0..4].copy_from_slice(&ATTR_DATA.to_le_bytes());
        out[4..8].copy_from_slice(&(total as u32).to_le_bytes());
        out[8] = 1;
        out[32..34].copy_from_slice(&(mp_off as u16).to_le_bytes());
        out[48..56].copy_from_slice(&file_size.to_le_bytes());
        out[mp_off..mp_off + runs_bytes.len()].copy_from_slice(runs_bytes);
        out
    }

    #[test]
    fn test_dataruns_signed_deltas_and_sparse() {
        // Run 1: count=2 (1B), offset=+10 (1B) -> header 0x11
        // Run 2: sparse count=3 -> header 0x01
        // Run 3: count=1, offset=-4 (0xFC) -> header 0x11
        let data = [0x11, 2, 10, 0x01, 3, 0x11, 1, 0xFC, 0x00];
        let runs = parse_dataruns(&data);
        assert_eq!(runs, vec![(Some(10), 2), (None, 3), (Some(6), 1)]);
    }

    #[test]
    fn test_synthetic_ntfs_recovers_deleted_tree_with_seq_increment() {
        let cluster_size = 4096usize;
        let total_clusters = 64usize;
        let mut img = vec![0u8; total_clusters * cluster_size];

        // Boot sector
        img[3..11].copy_from_slice(b"NTFS    ");
        img[11..13].copy_from_slice(&512u16.to_le_bytes());
        img[13] = 8; // 8 sectors * 512 = 4096 cluster
        img[40..48].copy_from_slice(&((total_clusters * 8) as u64).to_le_bytes());
        img[48..56].copy_from_slice(&2u64.to_le_bytes()); // MFT at cluster 2
        img[64] = (-10i8) as u8; // 2^10 = 1024 byte records

        // MFT starts at cluster 2 (8 records = 8192 bytes = 2 clusters)
        let mft_base = 2 * cluster_size;
        let mft0 = make_mft_record(1, FLAG_IN_USE, &make_nonres_data(&[0x11, 2, 2], 8 * 1024));
        img[mft_base..mft_base + 1024].copy_from_slice(&mft0);

        // Record 5: Root dir (in use)
        let rec5 = make_mft_record(5, FLAG_IN_USE | FLAG_IS_DIR, &make_fn_attr(".", 5, 5));
        img[mft_base + 5 * 1024..mft_base + 6 * 1024].copy_from_slice(&rec5);

        // Record 6: Deleted folder "Telegram" (deleted -> seq incremented from 3 to 4!)
        let rec6 = make_mft_record(4, FLAG_IS_DIR, &make_fn_attr("Telegram", 5, 5));
        img[mft_base + 6 * 1024..mft_base + 7 * 1024].copy_from_slice(&rec6);

        // Record 7: Deleted non-resident file "notes.txt" under deleted folder #6 (parent_seq=3)
        let payload = b"Hello OpenRecover NTFS!";
        img[10 * cluster_size..10 * cluster_size + payload.len()].copy_from_slice(payload);
        let mut attrs7 = make_fn_attr("notes.txt", 6, 3);
        attrs7.extend_from_slice(&make_nonres_data(&[0x11, 1, 10], payload.len() as u64));
        let rec7 = make_mft_record(2, 0, &attrs7);
        img[mft_base + 7 * 1024..mft_base + 8 * 1024].copy_from_slice(&rec7);

        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let cancel = AtomicBool::new(false);
        let (entries, _) = scan_ntfs(&dev, &cancel, &mut |_| {}).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel_path, "Telegram/notes.txt");
        assert_eq!(entries[0].health, FileHealth::Intact);
        assert_eq!(entries[0].size, payload.len() as u64);
        let recovered =
            crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1024).unwrap();
        assert_eq!(recovered, payload);
    }

    /// NTFS image laid out like a real volume: record 6 is `$Bitmap` (resident,
    /// 64 clusters) and a deleted "photo.jpg" (record 9) lives at cluster 10.
    /// `cluster10_in_use` marks that cluster as taken by another file.
    pub(super) fn ntfs_with_bitmap(cluster10_in_use: bool) -> Vec<u8> {
        let cluster_size = 4096usize;
        let total_clusters = 64usize;
        let mut img = vec![0u8; total_clusters * cluster_size];
        img[3..11].copy_from_slice(b"NTFS    ");
        img[11..13].copy_from_slice(&512u16.to_le_bytes());
        img[13] = 8;
        img[40..48].copy_from_slice(&((total_clusters * 8) as u64).to_le_bytes());
        img[48..56].copy_from_slice(&2u64.to_le_bytes());
        img[64] = (-10i8) as u8;

        // 12 records (3 clusters) starting at cluster 2.
        let mft_base = 2 * cluster_size;
        let put = |img: &mut Vec<u8>, n: usize, rec: Vec<u8>| {
            img[mft_base + n * 1024..mft_base + (n + 1) * 1024].copy_from_slice(&rec);
        };
        put(
            &mut img,
            0,
            make_mft_record(1, FLAG_IN_USE, &make_nonres_data(&[0x11, 3, 2], 12 * 1024)),
        );
        put(
            &mut img,
            5,
            make_mft_record(5, FLAG_IN_USE | FLAG_IS_DIR, &make_fn_attr(".", 5, 5)),
        );

        // Clusters 0-4 hold boot + MFT; optionally cluster 10 too.
        let mut bitmap = [0u8; 8];
        bitmap[0] = 0b0001_1111;
        if cluster10_in_use {
            bitmap[1] |= 1 << 2;
        }
        let mut attrs6 = make_fn_attr("$Bitmap", 5, 5);
        attrs6.extend_from_slice(&make_res_attr(ATTR_DATA, &bitmap));
        put(&mut img, 6, make_mft_record(6, FLAG_IN_USE, &attrs6));

        let payload = b"\xFF\xD8\xFF\xE0 deleted photo";
        img[10 * cluster_size..10 * cluster_size + payload.len()].copy_from_slice(payload);
        // $STANDARD_INFORMATION with distinct created / modified / MFT-changed times.
        let ft = |unix: u64| (unix + 11_644_473_600) * 10_000_000;
        let mut si = vec![0u8; 48];
        si[0..8].copy_from_slice(&ft(1_500_000_000).to_le_bytes());
        si[8..16].copy_from_slice(&ft(1_600_000_000).to_le_bytes());
        si[16..24].copy_from_slice(&ft(1_700_000_000).to_le_bytes());
        let mut attrs9 = make_res_attr(ATTR_STANDARD_INFO, &si);
        attrs9.extend_from_slice(&make_fn_attr("photo.jpg", 5, 5));
        attrs9.extend_from_slice(&make_nonres_data(&[0x11, 1, 10], payload.len() as u64));
        put(&mut img, 9, make_mft_record(2, 0, &attrs9));
        img
    }

    #[test]
    fn volume_allocation_reads_the_bitmap() {
        for in_use in [false, true] {
            let img = ntfs_with_bitmap(in_use);
            let (cluster, bm) = volume_allocation(&MemDevice(img)).expect("bitmap");
            assert!(cluster > 0);
            assert_eq!((bm[1] >> 2) & 1 == 1, in_use, "cluster 10");
            assert_eq!(bm[0], 0b0001_1111);
        }
    }

    #[test]
    fn test_bitmap_marks_reused_clusters_as_overwritten() {
        for (in_use, expected) in [(false, FileHealth::Intact), (true, FileHealth::Overwritten)] {
            let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(ntfs_with_bitmap(in_use)));
            let (entries, warnings) =
                scan_ntfs(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
            assert!(
                warnings.iter().all(|w| !w.contains("$Bitmap")),
                "{:?}",
                warnings
            );
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].rel_path, "photo.jpg");
            assert_eq!(entries[0].health, expected, "cluster 10 in use: {}", in_use);
            // "Modified", not "MFT record changed" (which the delete itself bumps).
            assert_eq!(entries[0].modified_unix, 1_600_000_000);
        }
    }

    /// One index entry: file reference, then a `$FILE_NAME` key.
    fn index_entry(file_seg: u64, file_seq: u16, parent: u64, name: &str, size: u64) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let key_len = 66 + units.len() * 2;
        let len = (16 + key_len + 7) & !7;
        let mut e = vec![0u8; len];
        let file_ref = file_seg | ((file_seq as u64) << 48);
        e[0..8].copy_from_slice(&file_ref.to_le_bytes());
        e[8..10].copy_from_slice(&(len as u16).to_le_bytes());
        e[10..12].copy_from_slice(&(key_len as u16).to_le_bytes());
        let k = 16;
        e[k..k + 8].copy_from_slice(&(parent | (5u64 << 48)).to_le_bytes());
        let ft = (1_650_000_000u64 + 11_644_473_600) * 10_000_000;
        e[k + 16..k + 24].copy_from_slice(&ft.to_le_bytes());
        e[k + 48..k + 56].copy_from_slice(&size.to_le_bytes());
        e[k + 64] = units.len() as u8;
        e[k + 65] = 1; // Win32 name
        for (i, u) in units.iter().enumerate() {
            e[k + 66 + i * 2..k + 68 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        e
    }

    /// Sets the `$FILE_NAME` attribute flags of an index entry built by `index_entry`.
    fn with_attrs(mut e: Vec<u8>, attrs: u32) -> Vec<u8> {
        e[16 + 56..16 + 60].copy_from_slice(&attrs.to_le_bytes());
        e
    }

    /// 4 KB `INDX` block with `live` entries in use and `slack` past the
    /// used length (where deleted entries linger), with a valid fixup.
    fn indx_block(live: &[Vec<u8>], slack: &[Vec<u8>]) -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        b[0..4].copy_from_slice(b"INDX");
        let first = 0x40usize; // entries start, relative to the block
        let mut p = first;
        for e in live {
            b[p..p + e.len()].copy_from_slice(e);
            p += e.len();
        }
        p += 16; // end-of-entries marker
        let used = p;
        for e in slack {
            b[p..p + e.len()].copy_from_slice(e);
            p += e.len();
        }
        b[0x18..0x1C].copy_from_slice(&((first - 0x18) as u32).to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&((used - 0x18) as u32).to_le_bytes());
        b[0x20..0x24].copy_from_slice(&((4096 - 0x18) as u32).to_le_bytes());
        // update sequence array at 0x28: value + 8 saved sector ends
        b[4..6].copy_from_slice(&0x28u16.to_le_bytes());
        b[6..8].copy_from_slice(&9u16.to_le_bytes());
        b[0x28..0x2A].copy_from_slice(&7u16.to_le_bytes());
        for i in 0..8 {
            let end = (i + 1) * 512 - 2;
            let saved = [b[end], b[end + 1]];
            b[0x2A + i * 2..0x2C + i * 2].copy_from_slice(&saved);
            b[end..end + 2].copy_from_slice(&7u16.to_le_bytes());
        }
        b
    }

    #[test]
    fn slack_names_keep_only_entries_of_this_folder() {
        let live = [index_entry(40, 1, 5, "still-here.txt", 10)];
        let slack = [
            index_entry(41, 2, 5, "old report.docx", 12_345),
            index_entry(42, 1, 99, "other folder.txt", 1), // wrong parent: noise
        ];
        let mut block = indx_block(&live, &slack);
        assert!(fixup_with_signature(&mut block, b"INDX"));
        let found = slack_names(&block, 5);
        assert_eq!(found.len(), 1, "{:?}", found);
        assert_eq!(found[0].name, "old report.docx");
        assert_eq!(found[0].file_seg, 41);
        assert_eq!(found[0].size, 12_345);
        assert_eq!(found[0].modified_unix, 1_650_000_000);
    }

    #[test]
    fn slack_names_skip_folders() {
        let slack = [
            with_attrs(index_entry(50, 1, 5, "Microsoft GameInput", 0), 0x1000_0000),
            with_attrs(index_entry(51, 1, 5, "kept.txt", 10), 0x20),
        ];
        let mut block = indx_block(&[], &slack);
        assert!(fixup_with_signature(&mut block, b"INDX"));
        let found = slack_names(&block, 5);
        assert_eq!(found.len(), 1, "{:?}", found);
        assert_eq!(found[0].name, "kept.txt");
    }

    #[test]
    fn slack_names_keep_a_zeroed_file_reference_as_zero() {
        let slack = [index_entry(0, 0, 5, "lost.docx", 99)];
        let mut block = indx_block(&[], &slack);
        assert!(fixup_with_signature(&mut block, b"INDX"));
        let found = slack_names(&block, 5);
        assert_eq!(found.len(), 1, "{:?}", found);
        assert_eq!(found[0].file_seg, 0);
    }

    fn name_only(path: &str, size: u64) -> RecoveredEntry {
        RecoveredEntry {
            id: 1,
            rel_path: path.to_string(),
            ext: String::new(),
            size,
            modified_unix: 1,
            fs_kind: FileSystemKind::Ntfs,
            health: FileHealth::NameOnly,
            category: FileCategory::Other,
            source: EntrySource::Index(0),
            payload: FilePayload::Empty,
        }
    }

    #[test]
    fn name_only_noise_is_filtered_like_shadow_results() {
        use crate::core::shadow::is_name_only_noise;
        for noisy in [
            "Windows/System32/old.dll",
            "Program Files/Microsoft GameInput/x.exe",
            "$Extend/$RmMetadata/x",
            "Users/me/AppData/Local/Foo/data.bin",
            "Users/me/AppData/Local/Google/Chrome/User Data/Default/Cache/f_000012",
            "Users/me/.codex/lock",
            "Users/me/Temp/a.dat",
            "Users/me/notes.log",
        ] {
            assert!(is_name_only_noise(&name_only(noisy, 100)), "{noisy}");
        }
        // A zero size in the index entry is not a reason to hide the name.
        assert!(!is_name_only_noise(&name_only(
            "Users/me/Documents/empty.txt",
            0
        )));
        assert!(!is_name_only_noise(&name_only(
            "Users/me/Documents/report.docx",
            100
        )));
    }

    #[test]
    fn name_only_with_a_live_twin_is_dropped() {
        let mut live = name_only("Users/me/Documents/Report.docx", 5);
        live.health = FileHealth::Existing;
        let mut names = vec![
            name_only("users/me/documents/report.docx", 9),
            name_only("Users/me/Documents/other.docx", 9),
        ];
        assert_eq!(drop_name_only_with_live_twin(&mut names, &[live]), 1);
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].rel_path, "Users/me/Documents/other.docx");
    }

    #[test]
    fn folder_index_leftovers_are_listed_as_name_only() {
        // Root folder (record 5) gets an $I30 index allocation at cluster 20.
        // Its slack names "old report.docx" as record 9, but record 9 is now
        // "photo.jpg": the report's data is gone, only its name is left.
        // A leftover that still matches record 9 adds nothing new.
        let mut img = ntfs_with_bitmap(false);
        let mut attrs5 = make_fn_attr(".", 5, 5);
        let mut alloc = make_nonres_data(&[0x11, 1, 20], 4096);
        alloc[0..4].copy_from_slice(&ATTR_INDEX_ALLOCATION.to_le_bytes());
        // name "$I30" right after the 64-byte header; mapping pairs moved behind it
        let name: Vec<u8> = "$I30".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let runs = alloc[64..].to_vec();
        alloc.truncate(64);
        alloc[9] = 4;
        alloc[10..12].copy_from_slice(&64u16.to_le_bytes());
        alloc.extend_from_slice(&name);
        alloc[32..34].copy_from_slice(&72u16.to_le_bytes());
        alloc.extend_from_slice(&runs);
        while !alloc.len().is_multiple_of(8) {
            alloc.push(0);
        }
        let total = alloc.len() as u32;
        alloc[4..8].copy_from_slice(&total.to_le_bytes());
        attrs5.extend_from_slice(&alloc);
        let mft_base = 2 * 4096;
        img[mft_base + 5 * 1024..mft_base + 6 * 1024].copy_from_slice(&make_mft_record(
            5,
            FLAG_IN_USE | FLAG_IS_DIR,
            &attrs5,
        ));
        let block = indx_block(
            &[],
            &[
                index_entry(9, 1, 5, "old report.docx", 12_345),
                index_entry(9, 2, 5, "photo.jpg", 17),
                // Hidden: a system file, a log, a name a live file carries
                // again, and a folder.
                index_entry(60, 1, 5, "pagefile.sys", 1000),
                index_entry(61, 1, 5, "setup.log", 1000),
                index_entry(62, 1, 5, "$BITMAP", 1000),
                with_attrs(index_entry(63, 1, 5, "Some Folder", 0), 0x1000_0000),
                // Reference zeroed: no MFT record to name.
                index_entry(0, 0, 5, "lost.docx", 77),
            ],
        );
        img[20 * 4096..21 * 4096].copy_from_slice(&block);

        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let (entries, warnings) =
            scan_ntfs_full(&dev, false, true, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let names: Vec<_> = entries
            .iter()
            .map(|e| (e.rel_path.as_str(), e.health))
            .collect();
        assert_eq!(
            names,
            [
                ("photo.jpg", FileHealth::Intact),
                ("old report.docx", FileHealth::NameOnly),
                ("lost.docx", FileHealth::NameOnly)
            ],
            "{:?}",
            warnings
        );
        assert_eq!(entries[1].size, 12_345);
        assert!(matches!(entries[1].payload, FilePayload::Empty));
        assert_eq!(entries[1].source, EntrySource::Index(9));
        assert_eq!(entries[2].source, EntrySource::Index(0));
        assert_eq!(entries[2].source.to_string(), "Index");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("folder indexes: 2 shown, 3 hidden")),
            "{:?}",
            warnings
        );

        // Off by default.
        let (plain, _) = scan_ntfs(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(plain.len(), 1);
    }

    #[test]
    fn cached_paths_match_the_uncached_walk() {
        let rec =
            |seq: u16, in_use: bool, is_dir: bool, name: &str, parent: (u64, u16)| CompactRecord {
                seq,
                in_use,
                is_dir,
                name: name.into(),
                parent_seg: parent.0,
                parent_seq: parent.1,
                modified_unix: 0,
                has_data: !is_dir,
                dos_name_only: false,
            };
        let mut r: HashMap<u64, CompactRecord> = HashMap::new();
        r.insert(5, rec(5, true, true, ".", (5, 5)));
        r.insert(20, rec(1, true, true, "Users", (5, 5)));
        r.insert(21, rec(3, true, true, "me", (20, 1)));
        r.insert(22, rec(4, false, true, "deleted dir", (21, 3))); // seq+1 after delete
        r.insert(30, rec(1, false, false, "a.jpg", (21, 3)));
        r.insert(31, rec(1, false, false, "b.jpg", (22, 3)));
        r.insert(32, rec(1, false, false, "stale.jpg", (21, 9))); // folder reused
        r.insert(33, rec(1, false, false, "lost.jpg", (999, 1))); // folder gone
        r.insert(40, rec(1, true, true, "loopA", (41, 1)));
        r.insert(41, rec(1, true, true, "loopB", (40, 1)));
        r.insert(42, rec(1, false, false, "in loop.txt", (40, 1)));
        r.insert(43, rec(1, false, false, "root.txt", (5, 5)));
        // 70 nested folders: deeper than the 64-level limit.
        let mut parent = (5u64, 5u16);
        for d in 0..70u64 {
            r.insert(100 + d, rec(1, true, true, &format!("d{}", d), parent));
            parent = (100 + d, 1);
        }
        r.insert(300, rec(1, false, false, "deep.txt", parent));
        r.insert(301, rec(1, false, false, "shallow.txt", (110, 1)));

        let mut cache = FolderCache::new();
        // Twice, so the second round is served from the cache.
        for _ in 0..2 {
            for seg in [30, 31, 32, 33, 42, 43, 300, 301, 21, 777] {
                assert_eq!(
                    reconstruct_path_cached(seg, &r, &mut cache),
                    reconstruct_path(seg, &r),
                    "record {}",
                    seg
                );
            }
        }
    }

    #[test]
    fn long_name_in_an_extension_record_replaces_the_8_3_name() {
        // Real volumes: a file with many attributes keeps only "WHATIF~2.MP4" in
        // its base record; the long name sits in an extension record.
        let mut img = ntfs_with_bitmap(false);
        let mft_base = 2 * 4096;
        let rec9 = &mut img[mft_base + 9 * 1024..mft_base + 10 * 1024];
        let name_at = rec9
            .windows(18)
            .position(|w| {
                w == "photo.jpg"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            })
            .unwrap();
        rec9[name_at - 1] = FILE_NAME_DOS; // namespace byte
        rec9[name_at..name_at + 18].copy_from_slice(
            &"PHOTO~1.J"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let mut ext = make_mft_record(1, FLAG_IN_USE, &make_fn_attr("holiday photo.jpg", 5, 5));
        ext[32..40].copy_from_slice(&9u64.to_le_bytes()); // base record reference
        img[mft_base + 10 * 1024..mft_base + 11 * 1024].copy_from_slice(&ext);

        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let (entries, _) = scan_ntfs(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel_path, "holiday photo.jpg");
    }

    /// A deleted "big.bin" whose record 8 holds its first cluster ('A's), and
    /// record 9 the second (100 'B's), as an extension of record `base`.
    /// `swapped`: the pieces are listed, and held, the other way round.
    fn ntfs_with_extension(base: u64, swapped: bool) -> Vec<u8> {
        // Regression: the $ATTRIBUTE_LIST also names the base record itself; following
        // that entry added the first fragment twice and replaced the file's second half
        // with a copy of its first.
        let cluster_size = 4096usize;
        let total_clusters = 64usize;
        let mut img = vec![0u8; total_clusters * cluster_size];
        img[3..11].copy_from_slice(b"NTFS    ");
        img[11..13].copy_from_slice(&512u16.to_le_bytes());
        img[13] = 8;
        img[40..48].copy_from_slice(&((total_clusters * 8) as u64).to_le_bytes());
        img[48..56].copy_from_slice(&2u64.to_le_bytes());
        img[64] = (-10i8) as u8;

        let mft_base = 2 * cluster_size;
        let put = |img: &mut Vec<u8>, n: usize, rec: Vec<u8>| {
            img[mft_base + n * 1024..mft_base + (n + 1) * 1024].copy_from_slice(&rec);
        };
        put(
            &mut img,
            0,
            make_mft_record(1, FLAG_IN_USE, &make_nonres_data(&[0x11, 3, 2], 12 * 1024)),
        );
        put(
            &mut img,
            5,
            make_mft_record(5, FLAG_IN_USE | FLAG_IS_DIR, &make_fn_attr(".", 5, 5)),
        );

        // File data: cluster 10 (VCN 0, in base record 8) + cluster 20 (VCN 1, in record 9).
        let first = vec![b'A'; cluster_size];
        let second = vec![b'B'; 100];
        img[10 * cluster_size..11 * cluster_size].copy_from_slice(&first);
        img[20 * cluster_size..20 * cluster_size + 100].copy_from_slice(&second);
        let file_size = (cluster_size + 100) as u64;

        let list_entry = |seg: u64, vcn: u64| {
            let mut e = vec![0u8; 32];
            e[0..4].copy_from_slice(&ATTR_DATA.to_le_bytes());
            e[4..6].copy_from_slice(&32u16.to_le_bytes());
            e[8..16].copy_from_slice(&vcn.to_le_bytes());
            e[16..24].copy_from_slice(&seg.to_le_bytes());
            e
        };
        let mut one = make_nonres_data(&[0x11, 1, 10], file_size);
        let mut two = make_nonres_data(&[0x11, 1, 20], 0);
        two[16..24].copy_from_slice(&1u64.to_le_bytes()); // lowest VCN
        let mut list = list_entry(8, u64::from(swapped)); // the base record itself
        list.extend(list_entry(9, u64::from(!swapped)));
        if swapped {
            std::mem::swap(&mut one, &mut two);
        }
        let mut attrs8 = make_fn_attr("big.bin", 5, 5);
        attrs8.extend(make_res_attr(ATTR_ATTRIBUTE_LIST, &list));
        attrs8.extend(one);
        put(&mut img, 8, make_mft_record(2, 0, &attrs8));
        let mut rec9 = make_mft_record(2, 0, &two);
        rec9[32..40].copy_from_slice(&base.to_le_bytes());
        put(&mut img, 9, rec9);
        img
    }

    fn scan_image(img: Vec<u8>) -> (Arc<dyn BlockDevice>, Vec<RecoveredEntry>) {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        let (entries, _) = scan_ntfs(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
        (dev, entries)
    }

    #[test]
    fn test_attribute_list_does_not_duplicate_base_record_runs() {
        for swapped in [false, true] {
            let (dev, entries) = scan_image(ntfs_with_extension(8, swapped));
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].rel_path, "big.bin");
            assert_eq!(entries[0].health, FileHealth::Intact);
            let got = crate::core::recover::read_entry_bytes(dev.as_ref(), &entries[0], 1 << 20);
            let mut expected = vec![b'A'; 4096];
            expected.extend([b'B'; 100]);
            assert_eq!(got.unwrap(), expected, "swapped: {swapped}");
        }
    }

    #[test]
    fn an_extension_record_that_went_to_another_file_is_not_used() {
        let (_, entries) = scan_image(ntfs_with_extension(7, false));
        assert_eq!(entries[0].rel_path, "big.bin");
        assert_eq!(entries[0].size, 4196);
        assert_eq!(entries[0].health, FileHealth::PartialOrCorrupted);
    }

    #[test]
    fn update_sequences_are_512_bytes_apart_whatever_the_sector_size() {
        let mut rec = vec![0u8; 1024];
        rec[..4].copy_from_slice(b"FILE");
        rec[510..512].copy_from_slice(b"xy");
        rec[1022..1024].copy_from_slice(b"zw");
        set_usa(&mut rec, 7);
        assert!(apply_usa_fixup(&mut rec));
        assert_eq!((&rec[510..512], &rec[1022..1024]), (&b"xy"[..], &b"zw"[..]));
        // Cut short by the end of an image, with the array past the end.
        rec[4..6].copy_from_slice(&200u16.to_le_bytes());
        assert!(!apply_usa_fixup(&mut rec[..100]));

        // A volume on a disk with 4096-byte sectors.
        let mut img = ntfs_with_bitmap(false);
        img[11..13].copy_from_slice(&4096u16.to_le_bytes());
        img[13] = 1;
        img[40..48].copy_from_slice(&64u64.to_le_bytes());
        let (_, entries) = scan_image(img);
        assert_eq!(entries[0].health, FileHealth::Intact);
    }

    #[test]
    fn nonsense_in_records_ends_in_an_answer() {
        // A compression unit of 2^70 clusters.
        for unit in [9u8, 30, 63, 70, 255] {
            let mut data = make_nonres_data(&[0x11, 1, 10], 4096);
            data[12] = ATTR_FLAG_COMPRESSED as u8;
            data[34] = unit;
            let rec = make_mft_record(2, 0, &data);
            assert!(parse_unnamed_data_spec(&rec, 9, 64, None).is_none());
        }
        // An $MFT of 2^60 bytes that is one hole behind its first clusters.
        let mut img = ntfs_with_bitmap(false);
        let runs = [0x11, 3, 2, 0x07, 0, 0, 0, 0, 0, 0, 1];
        let rec = make_mft_record(1, FLAG_IN_USE, &make_nonres_data(&runs, 1 << 60));
        img[2 * 4096..2 * 4096 + 1024].copy_from_slice(&rec);
        let (_, entries) = scan_image(img);
        assert_eq!(entries.len(), 1);
        // An attribute list too short to have a header, at the end of record 0.
        let mut mft0 = make_mft_record(1, FLAG_IN_USE, &[]);
        mft0[20..22].copy_from_slice(&1008u16.to_le_bytes());
        mft0[1008..1012].copy_from_slice(&ATTR_ATTRIBUTE_LIST.to_le_bytes());
        mft0[1012..1016].copy_from_slice(&16u32.to_le_bytes());
        mft0[1016] = 0;
        let img = ntfs_with_bitmap(false);
        let info = parse_boot_sector(&img[..512]).unwrap();
        extend_mft_runs(&MemDevice(img), &info, &mft0, &mut vec![(Some(2), 3)]);
    }

    #[test]
    fn lznt1_chunks_are_4096_bytes_and_packed_on_their_own() {
        // A stored chunk of 3 bytes, then one with "ab" and 8 bytes from it.
        let data = [
            0x02, 0x30, b'x', b'y', b'z', 0x04, 0xB0, 0b100, b'a', b'b', 0x05, 0x10,
        ];
        let out = lznt1_decompress(&data, 8192).unwrap();
        assert_eq!(&out[..4], b"xyz\0");
        assert_eq!(&out[4096..], b"ababababab");
        // Reaching back into the chunk before.
        let data = [0x02, 0x30, b'x', b'y', b'z', 0x02, 0xB0, 0b1, 0x05, 0x10];
        assert!(lznt1_decompress(&data, 8192).is_none());
        // Anything at all: no panic, and never too much.
        let mut x = 1u32;
        for round in 0..4000 {
            let junk: Vec<u8> = (0..round % 700)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 24) as u8
                })
                .collect();
            for want in [100, 65_536, 1 << 20] {
                assert!(lznt1_decompress(&junk, want).is_none_or(|o| o.len() <= want));
            }
        }
    }

    #[test]
    fn a_name_without_a_dot_has_no_extension() {
        let mut img = ntfs_with_bitmap(false);
        let mut attrs = make_fn_attr("README", 5, 5);
        attrs.extend(make_nonres_data(&[0x11, 1, 10], 20));
        let at = 2 * 4096 + 9 * 1024;
        img[at..at + 1024].copy_from_slice(&make_mft_record(2, 0, &attrs));
        let (_, entries) = scan_image(img);
        assert_eq!(
            (entries[0].rel_path.as_str(), entries[0].ext.as_str()),
            ("README", "")
        );
    }

    #[test]
    fn test_corrupt_cluster_size_is_rejected_not_panicking() {
        let mut boot = vec![0u8; 512];
        boot[3..11].copy_from_slice(b"NTFS    ");
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[64] = (-10i8) as u8;
        for spc in [0u8, 3, 0x80 + 1, 0x9C, 0xC0] {
            boot[13] = spc;
            assert!(parse_boot_sector(&boot).is_err(), "spc byte {:#x}", spc);
        }
        boot[13] = 8;
        boot[64] = 0x80; // -128: used to overflow the negation
        assert!(parse_boot_sector(&boot).is_err());
    }

    #[test]
    fn test_allocated_clusters_counts_only_set_bits() {
        let bitmap = [0b1010_0000u8, 0b0000_0001];
        assert_eq!(allocated_clusters(&bitmap, &[(Some(4), 4)]), 2); // clusters 5, 7
        assert_eq!(allocated_clusters(&bitmap, &[(Some(0), 4), (None, 9)]), 0);
        assert_eq!(allocated_clusters(&bitmap, &[(Some(8), 100)]), 1); // past end ignored
    }

    /// `ntfs_with_bitmap` with the MFT grown to 20 records (clusters 2-6) and a
    /// live (not deleted) "live.txt" in record 17 (user files start at 16+).
    pub(super) fn ntfs_with_live_file() -> Vec<u8> {
        let mut img = ntfs_with_bitmap(false);
        let cluster_size = 4096usize;
        let mft_base = 2 * cluster_size;
        img[mft_base..mft_base + 1024].copy_from_slice(&make_mft_record(
            1,
            FLAG_IN_USE,
            &make_nonres_data(&[0x11, 5, 2], 20 * 1024),
        ));
        img[12 * cluster_size..12 * cluster_size + 9].copy_from_slice(b"live data");
        let mut attrs = make_fn_attr("live.txt", 5, 5);
        attrs.extend_from_slice(&make_nonres_data(&[0x11, 1, 12], 9));
        img[mft_base + 17 * 1024..mft_base + 18 * 1024].copy_from_slice(&make_mft_record(
            1,
            FLAG_IN_USE,
            &attrs,
        ));
        img
    }

    fn scan_img(img: Vec<u8>, include_existing: bool) -> (Vec<RecoveredEntry>, Vec<String>) {
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDevice(img));
        scan_ntfs_ex(&dev, include_existing, &AtomicBool::new(false), &mut |_| {}).unwrap()
    }

    #[test]
    fn existing_files_are_listed_only_when_asked() {
        let (deleted_only, _) = scan_img(ntfs_with_live_file(), false);
        assert_eq!(deleted_only.len(), 1);
        assert_eq!(deleted_only[0].name(), "photo.jpg");

        let (all, _) = scan_img(ntfs_with_live_file(), true);
        let live = all
            .iter()
            .find(|e| e.name() == "live.txt")
            .expect("live file");
        assert_eq!(all.len(), 2, "system records ($MFT, $Bitmap) stay hidden");
        assert_eq!(live.health, FileHealth::Existing);
        let dev = MemDevice(ntfs_with_live_file());
        assert_eq!(
            crate::core::recover::read_entry_bytes(&dev, live, 1024).unwrap(),
            b"live data"
        );
    }

    #[test]
    fn wiped_boot_sector_is_read_from_its_backup() {
        let mut img = ntfs_with_live_file();
        let end = img.len();
        let boot: Vec<u8> = img[..512].to_vec();
        img[end - 512..].copy_from_slice(&boot);
        img[..512].fill(0);

        let (entries, warnings) = scan_img(img, false);
        assert!(
            warnings.iter().any(|w| w.contains("backup")),
            "{:?}",
            warnings
        );
        // The volume no longer opens in Windows: live files are listed by themselves.
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn damaged_mft_record_zero_is_read_from_the_mirror() {
        let mut img = ntfs_with_live_file();
        let cluster_size = 4096usize;
        let mft_base = 2 * cluster_size;
        let rec0: Vec<u8> = img[mft_base..mft_base + 1024].to_vec();
        img[20 * cluster_size..20 * cluster_size + 1024].copy_from_slice(&rec0);
        img[56..64].copy_from_slice(&20u64.to_le_bytes()); // $MFTMirr at cluster 20
        img[mft_base..mft_base + 1024].fill(0);

        let (entries, warnings) = scan_img(img, false);
        assert!(
            warnings.iter().any(|w| w.contains("$MFTMirr")),
            "{:?}",
            warnings
        );
        assert_eq!(entries.len(), 2);
    }
}
