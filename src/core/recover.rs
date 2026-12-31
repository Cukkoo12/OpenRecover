use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crate::core::device::BlockDevice;
use crate::core::ntfs::lznt1_decompress;
use crate::core::types::{FileHealth, FilePayload, RecoverEvent, RecoverSummary, RecoveredEntry};
use crate::core::verify::{self, Sha256, Verdict};

/// Choices for [`recover_entries_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RecoverOptions {
    /// Files that came back all zeros (TRIM) go to `_TRIM_Zeroed`.
    pub separate_trimmed: bool,
    /// Open every recovered file to check it is whole (photos decode, ZIP
    /// CRCs match, ...) and write its SHA-256 into the report.
    pub verify: bool,
    /// Full photo decoder for `verify`; without it photos get structural
    /// checks only (see [`verify::ImageDecoder`]).
    pub image_decoder: Option<verify::ImageDecoder>,
}

const RESERVED_WIN_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn sanitize_component(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| {
            if (c as u32) < 32 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    while cleaned.ends_with([' ', '.']) {
        cleaned.pop();
    }
    if cleaned.is_empty() {
        cleaned = "_empty".to_string();
    }
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED_WIN_NAMES.contains(&stem.as_str()) {
        cleaned = format!("_{}", cleaned);
    }
    cleaned
}

#[cfg(windows)]
pub(crate) fn to_long_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let s = abs.to_string_lossy();
    if s.starts_with(r"\\?\") {
        return abs;
    }
    // Windows skips all path clean-up after `\\?\`: `/` would become part of a
    // name (`--out C:/Restored` failed every file) and `..` would not go up.
    let mut clean = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    let s = clean.to_string_lossy().replace('/', "\\");
    if let Some(unc) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{}", unc))
    } else {
        PathBuf::from(format!(r"\\?\{}", s))
    }
}

#[cfg(not(windows))]
pub(crate) fn to_long_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Read up to `max_bytes` from an entry for instant UI preview (image / text / hex).
pub fn read_entry_bytes(
    dev: &dyn BlockDevice,
    entry: &RecoveredEntry,
    max_bytes: usize,
) -> io::Result<Vec<u8>> {
    match &entry.payload {
        FilePayload::Empty => Ok(Vec::new()),
        FilePayload::Inline(data) => {
            let take = data.len().min(max_bytes);
            Ok(data[..take].to_vec())
        }
        FilePayload::Extents {
            runs,
            unit_bytes,
            file_size,
            compressed,
            compression_unit_bytes,
        } => {
            let target = (*file_size as usize).min(max_bytes);
            let mut out = Vec::with_capacity(target);
            stream_extents(
                dev,
                runs,
                *unit_bytes,
                *file_size,
                *compressed,
                *compression_unit_bytes,
                target,
                &mut |chunk| {
                    out.extend_from_slice(chunk);
                    Ok(())
                },
            )?;
            Ok(out)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stream_extents(
    dev: &dyn BlockDevice,
    runs: &[(Option<u64>, u64)],
    unit_bytes: u64,
    file_size: u64,
    compressed: bool,
    compression_unit_bytes: u64,
    limit_bytes: usize,
    sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let want_total = (file_size as usize).min(limit_bytes);
    if want_total == 0 {
        return Ok(());
    }

    if compressed && compression_unit_bytes > 0 && unit_bytes > 0 {
        let cu_clusters = (compression_unit_bytes / unit_bytes).max(1);
        let mut cur_cu_runs: Vec<(Option<u64>, u64)> = Vec::new();
        let mut cur_cu_rem = cu_clusters;
        let mut written = 0usize;

        let mut flush_cu =
            |cu_runs: &[(Option<u64>, u64)], written_so_far: &mut usize| -> io::Result<bool> {
                let need = (want_total - *written_so_far).min(compression_unit_bytes as usize);
                let all_sparse = cu_runs.iter().all(|(o, _)| o.is_none());
                let has_sparse = cu_runs.iter().any(|(o, _)| o.is_none());
                if all_sparse {
                    sink(&vec![0u8; need])?;
                    *written_so_far += need;
                } else if has_sparse {
                    let mut raw = Vec::new();
                    for &(off_opt, cnt) in cu_runs {
                        if let Some(unit_idx) = off_opt {
                            let byte_len = (cnt * unit_bytes) as usize;
                            let part = dev.read_at(unit_idx * unit_bytes, byte_len)?;
                            raw.extend_from_slice(&part);
                        }
                    }
                    let mut unit = lznt1_decompress(&raw, compression_unit_bytes as usize)
                        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "LZNT1 error"))?;
                    // One that ends early is zeros from there; the next unit
                    // keeps its place.
                    unit.resize(need, 0);
                    sink(&unit)?;
                    *written_so_far += need;
                } else {
                    for &(off_opt, cnt) in cu_runs {
                        if *written_so_far >= want_total {
                            break;
                        }
                        if let Some(unit_idx) = off_opt {
                            let avail = (cnt * unit_bytes) as usize;
                            let take = avail.min(want_total - *written_so_far);
                            let part = dev.read_at(unit_idx * unit_bytes, take)?;
                            sink(&part)?;
                            *written_so_far += part.len();
                            if part.len() < take {
                                return Ok(false);
                            }
                        }
                    }
                }
                Ok(*written_so_far < want_total)
            };

        for &(mut off_opt, mut cnt) in runs {
            while cnt > 0 && written < want_total {
                let take = cnt.min(cur_cu_rem);
                cur_cu_runs.push((off_opt, take));
                cur_cu_rem -= take;
                cnt -= take;
                off_opt = off_opt.map(|o| o + take);
                if cur_cu_rem == 0 {
                    let cont = flush_cu(&cur_cu_runs, &mut written)?;
                    cur_cu_runs.clear();
                    cur_cu_rem = cu_clusters;
                    if !cont {
                        return Ok(());
                    }
                }
            }
        }
        if !cur_cu_runs.is_empty() && written < want_total {
            let _ = flush_cu(&cur_cu_runs, &mut written)?;
        }
        return Ok(());
    }

    let mut written = 0usize;
    const STREAM_CHUNK: usize = 1024 * 1024;
    for &(off_opt, cnt) in runs {
        if written >= want_total {
            break;
        }
        let run_bytes = cnt.saturating_mul(unit_bytes);
        let mut in_run = 0u64;
        while in_run < run_bytes && written < want_total {
            let rem_file = want_total - written;
            let rem_run = (run_bytes - in_run) as usize;
            let step = STREAM_CHUNK.min(rem_file).min(rem_run);
            match off_opt {
                None => {
                    sink(&vec![0u8; step])?;
                    written += step;
                }
                Some(unit_idx) => {
                    let disk_off = unit_idx.saturating_mul(unit_bytes).saturating_add(in_run);
                    let chunk = dev.read_at(disk_off, step)?;
                    if chunk.is_empty() {
                        return Ok(());
                    }
                    sink(&chunk)?;
                    written += chunk.len();
                    if chunk.len() < step {
                        return Ok(());
                    }
                }
            }
            in_run += step as u64;
        }
    }
    Ok(())
}

fn build_dest_path(base: &Path, rel_path: &str, used: &mut HashSet<String>, id: u64) -> PathBuf {
    let mut parts: Vec<String> = rel_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .map(sanitize_component)
        .collect();
    if parts.is_empty() {
        parts.push(format!("file_{}", id));
    }
    let key = parts
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("/");

    if !used.insert(key) {
        if let Some(last) = parts.last_mut() {
            *last = with_suffix(last, &id.to_string());
        }
    }

    let mut p = base.to_path_buf();
    for part in parts {
        p.push(part);
    }
    not_existing(p, id)
}

/// `photo.jpg` + `42` -> `photo_42.jpg`.
fn with_suffix(name: &str, suffix: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{}_{}.{}", stem, suffix, ext),
        _ => format!("{}_{}", name, suffix),
    }
}

/// Never overwrite a file left by an earlier recovery into the same folder:
/// append the entry id (and a counter if needed) until the name is free.
fn not_existing(path: PathBuf, id: u64) -> PathBuf {
    if !to_long_path(&path).exists() {
        return path;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    for n in 0u32.. {
        let suffix = if n == 0 {
            id.to_string()
        } else {
            format!("{}_{}", id, n)
        };
        let candidate = path.with_file_name(with_suffix(&name, &suffix));
        if !to_long_path(&candidate).exists() {
            return candidate;
        }
    }
    unreachable!()
}

/// Gives the recovered file its original "modified" time (known for NTFS / FAT /
/// exFAT entries; carved files have none). Must run after the last write.
fn restore_mtime(f: &File, entry: &RecoveredEntry) {
    if entry.modified_unix > 0 {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(entry.modified_unix as u64);
        let _ = f.set_modified(t);
    }
}

/// One line of the recovery report.
struct ReportRow {
    status: &'static str,
    expected: u64,
    written: u64,
    source: String,
    original: String,
    saved: String,
    error: String,
    sha256: String,
    check: String,
    /// What the scan said about the file, so the report never loses it.
    health: &'static str,
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// `YYYYMMDD-HHMMSS` (UTC) for report file names, without a date crate.
pub(crate) fn utc_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = crate::core::types::civil_from_unix(secs);
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, mo, d, h, mi, s)
}

/// Writes `OpenRecover_Report_<UTC stamp>.csv` (UTF-8 with BOM so Excel shows
/// Turkish characters) and returns its path.
fn write_report(dest_dir: &Path, rows: &[ReportRow]) -> io::Result<PathBuf> {
    let path = dest_dir.join(format!("OpenRecover_Report_{}.csv", utc_stamp()));
    let mut out = String::from(
        "\u{FEFF}status,expected_bytes,written_bytes,source,original_path,saved_to,error,check,sha256,health\r\n",
    );
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{}\r\n",
            r.status,
            r.expected,
            r.written,
            csv_field(&r.source),
            csv_field(&r.original),
            csv_field(&r.saved),
            csv_field(&r.error),
            csv_field(&r.check),
            r.sha256,
            csv_field(r.health),
        ));
    }
    fs::create_dir_all(to_long_path(dest_dir))?;
    fs::write(to_long_path(&path), out)?;
    Ok(path)
}

/// Recover a selected list of entries into `dest_dir` safely.
///
/// Every file gets one row in a CSV report in `dest_dir`. A file the device could
/// only partly read is counted as `partial`, not `recovered`, so the summary never
/// overstates what came back intact.
pub fn recover_entries(
    dev: &Arc<dyn BlockDevice>,
    entries: &[RecoveredEntry],
    dest_dir: &Path,
    separate_trimmed: bool,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(RecoverEvent),
) -> RecoverSummary {
    let opts = RecoverOptions {
        separate_trimmed,
        ..Default::default()
    };
    recover_entries_with(dev, entries, dest_dir, &opts, cancel, progress_cb)
}

/// [`recover_entries`] with [`RecoverOptions`] (verification, SHA-256).
pub fn recover_entries_with(
    dev: &Arc<dyn BlockDevice>,
    entries: &[RecoveredEntry],
    dest_dir: &Path,
    opts: &RecoverOptions,
    cancel: &AtomicBool,
    progress_cb: &mut dyn FnMut(RecoverEvent),
) -> RecoverSummary {
    crate::core::background_priority();
    let separate_trimmed = opts.separate_trimmed;
    let started = Instant::now();
    let mut summary = RecoverSummary {
        dest_dir: dest_dir.to_string_lossy().to_string(),
        ..Default::default()
    };

    let trim_dir = dest_dir.join("_TRIM_Zeroed");
    let mut used_paths: HashSet<String> = HashSet::new();
    let mut rows: Vec<ReportRow> = Vec::with_capacity(entries.len());
    let total = entries.len();

    for (idx, entry) in entries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }

        let dest = build_dest_path(dest_dir, &entry.rel_path, &mut used_paths, entry.id);
        let mut row = ReportRow {
            status: "error",
            expected: entry.size,
            written: 0,
            source: entry.source.to_string(),
            original: entry.rel_path.clone(),
            saved: String::new(),
            error: String::new(),
            sha256: String::new(),
            check: String::new(),
            health: entry.health.label(false),
        };
        let mut hasher = opts.verify.then(Sha256::new);

        if entry.health == FileHealth::NameOnly {
            // Only the name survived; writing an empty file would look like a
            // recovered one.
            row.status = "name_only";
            row.error = "only the name is left; the data belongs to other files now".to_string();
            rows.push(row);
        } else if entry.size > 0 && matches!(entry.payload, FilePayload::Empty) {
            // An empty file with its name would look like a recovered one.
            summary.skipped_errors += 1;
            row.error = "where its data is could not be read".to_string();
            rows.push(row);
        } else if entry.size == 0 {
            let lp = to_long_path(&dest);
            if let Some(parent) = lp.parent() {
                let _ = fs::create_dir_all(parent);
            }
            match File::create(&lp) {
                Ok(f) => {
                    restore_mtime(&f, entry);
                    summary.recovered_zero_size += 1;
                    row.status = "zero_byte";
                    row.saved = dest.to_string_lossy().to_string();
                }
                Err(e) => {
                    summary.skipped_errors += 1;
                    row.error = e.to_string();
                }
            }
            rows.push(row);
        } else {
            let mut wrote_bytes = 0u64;
            let mut has_nonzero = false;
            let mut saved_at = dest.clone();
            let bad_before = dev.unreadable_sectors();

            let res: io::Result<()> = (|| -> io::Result<()> {
                match &entry.payload {
                    FilePayload::Empty => Ok(()),
                    FilePayload::Inline(data) => {
                        has_nonzero = data.iter().any(|&b| b != 0);
                        if separate_trimmed && !has_nonzero {
                            saved_at = not_existing(
                                trim_dir.join(dest.strip_prefix(dest_dir).unwrap_or(&dest)),
                                entry.id,
                            );
                        }
                        let lp = to_long_path(&saved_at);
                        if let Some(parent) = lp.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        let mut f = File::create(&lp)?;
                        f.write_all(data)?;
                        if let Some(h) = hasher.as_mut() {
                            h.update(data);
                        }
                        restore_mtime(&f, entry);
                        wrote_bytes = data.len() as u64;
                        Ok(())
                    }
                    FilePayload::Extents {
                        runs,
                        unit_bytes,
                        file_size,
                        compressed,
                        compression_unit_bytes,
                    } => {
                        let lp = to_long_path(&dest);
                        if let Some(parent) = lp.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        let mut f = File::create(&lp)?;
                        stream_extents(
                            dev.as_ref(),
                            runs,
                            *unit_bytes,
                            *file_size,
                            *compressed,
                            *compression_unit_bytes,
                            *file_size as usize,
                            &mut |chunk| {
                                if !has_nonzero && chunk.iter().any(|&b| b != 0) {
                                    has_nonzero = true;
                                }
                                f.write_all(chunk)?;
                                if let Some(h) = hasher.as_mut() {
                                    h.update(chunk);
                                }
                                wrote_bytes += chunk.len() as u64;
                                Ok(())
                            },
                        )?;
                        restore_mtime(&f, entry);
                        drop(f);
                        if separate_trimmed && !has_nonzero && wrote_bytes > 0 {
                            let trim_target = not_existing(
                                trim_dir.join(dest.strip_prefix(dest_dir).unwrap_or(&dest)),
                                entry.id,
                            );
                            let trim_lp = to_long_path(&trim_target);
                            if let Some(tp) = trim_lp.parent() {
                                let _ = fs::create_dir_all(tp);
                            }
                            if fs::rename(&lp, &trim_lp).is_ok() {
                                saved_at = trim_target;
                            }
                        }
                        Ok(())
                    }
                }
            })();

            row.written = wrote_bytes;
            row.saved = saved_at.to_string_lossy().to_string();
            let bad_in_file = dev.unreadable_sectors().saturating_sub(bad_before);
            match res {
                Ok(()) => {
                    if separate_trimmed && !has_nonzero && wrote_bytes > 0 {
                        summary.separated_trimmed += 1;
                        row.status = "trim_zeroed";
                    } else if entry.health == FileHealth::Overwritten {
                        summary.recovered_overwritten += 1;
                        summary.bytes_written += wrote_bytes;
                        row.status = "overwritten";
                        row.error =
                            "another file uses this space now; the content is likely not this file's"
                                .to_string();
                    } else if bad_in_file > 0 {
                        // Full length written, but some sectors are zeros from a bad area.
                        summary.recovered_partial += 1;
                        summary.bytes_written += wrote_bytes;
                        row.status = "partial";
                        row.error =
                            format!("{} unreadable sector(s) filled with zeros", bad_in_file);
                    } else if wrote_bytes < entry.size {
                        summary.recovered_partial += 1;
                        summary.bytes_written += wrote_bytes;
                        row.status = "partial";
                        row.error =
                            format!("device returned {} of {} bytes", wrote_bytes, entry.size);
                    } else if entry.health == FileHealth::PartialOrCorrupted {
                        summary.recovered_partial += 1;
                        summary.bytes_written += wrote_bytes;
                        row.status = "partial";
                        row.error =
                            "the file system no longer describes the whole file".to_string();
                    } else {
                        summary.recovered_intact += 1;
                        summary.bytes_written += wrote_bytes;
                        row.status = "recovered";
                    }
                }
                Err(e) => {
                    summary.skipped_errors += 1;
                    row.error = e.to_string();
                }
            }
            if let Some(h) = hasher.take() {
                if matches!(row.status, "recovered" | "partial" | "overwritten") {
                    row.sha256 = h.finish_hex();
                    if verify::can_verify(&entry.ext) {
                        match verify::verify_file_with(
                            &to_long_path(&saved_at),
                            &entry.ext,
                            opts.image_decoder,
                        ) {
                            Verdict::Ok => {
                                summary.verified_ok += 1;
                                row.check = "ok".to_string();
                            }
                            Verdict::Bad(why) => {
                                summary.verified_bad += 1;
                                row.check = format!("corrupt: {}", why);
                            }
                            Verdict::Unchecked => {}
                        }
                    }
                }
            }
            rows.push(row);
        }

        if (idx + 1) % 50 == 0 || idx + 1 == total {
            progress_cb(RecoverEvent::Progress {
                done_files: idx + 1,
                total_files: total,
                bytes_written: summary.bytes_written,
                current_file: entry.name().to_string(),
            });
        }
    }

    if !rows.is_empty() {
        summary.report_path = write_report(dest_dir, &rows)
            .ok()
            .map(|p| p.to_string_lossy().to_string());
    }
    summary.elapsed_secs = started.elapsed().as_secs_f64();
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{FileCategory, FileHealth, FileSystemKind};

    /// In-memory device; reads past `readable` come back short, like a failing disk.
    struct MemDev {
        data: Vec<u8>,
        readable: usize,
    }
    impl BlockDevice for MemDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let o = offset as usize;
            let end = (o + len).min(self.readable).min(self.data.len());
            if o >= end {
                return Ok(Vec::new());
            }
            Ok(self.data[o..end].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.data.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    fn entry(id: u64, rel_path: &str, offset: u64, size: u64) -> RecoveredEntry {
        RecoveredEntry {
            id,
            rel_path: rel_path.to_string(),
            ext: "bin".into(),
            size,
            modified_unix: 0,
            fs_kind: FileSystemKind::RawCarved,
            health: FileHealth::Intact,
            category: FileCategory::Other,
            source: Default::default(),
            payload: FilePayload::Extents {
                runs: vec![(Some(offset), size)],
                unit_bytes: 1,
                file_size: size,
                compressed: false,
                compression_unit_bytes: 0,
            },
        }
    }

    #[test]
    fn a_file_whose_data_was_not_found_is_an_error_not_an_empty_file() {
        let dir = temp_dir("nodata");
        let mut lost = entry(1, "lost.docx", 0, 5000);
        lost.payload = FilePayload::Empty;
        let mut empty = entry(2, "empty.txt", 0, 0);
        empty.payload = FilePayload::Empty;
        let dev = MemDev {
            data: vec![0; 512],
            readable: 512,
        };
        let sum = run(dev, &[lost, empty], &dir);
        assert_eq!((sum.skipped_errors, sum.recovered_zero_size), (1, 1));
        assert!(!dir.join("lost.docx").exists());
        assert!(dir.join("empty.txt").exists());
        let lines = report_lines(&sum);
        assert!(lines
            .iter()
            .any(|l| l.contains("lost.docx") && l.contains("error")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compressed_files_with_runs_longer_than_a_unit_come_back_whole() {
        // Units of 4 clusters of 512 bytes: three stored as they are in one run,
        // one packed (a cluster and a hole) that ends early, and one more stored.
        let mut data: Vec<u8> = (0..32 * 512).map(|i| (i / 512) as u8 + 1).collect();
        data[12 * 512..12 * 512 + 7].copy_from_slice(&[0x02, 0x30, b'x', b'y', b'z', 0, 0]);
        let runs = vec![(Some(0), 12), (Some(12), 1), (None, 3), (Some(20), 4)];
        let mut want = data[..12 * 512].to_vec();
        want.extend(b"xyz");
        want.resize(16 * 512, 0);
        want.extend(&data[20 * 512..23 * 512 + 100]);
        let mut e = entry(1, "packed.bin", 0, want.len() as u64);
        e.payload = FilePayload::Extents {
            runs,
            unit_bytes: 512,
            file_size: want.len() as u64,
            compressed: true,
            compression_unit_bytes: 2048,
        };
        let readable = data.len();
        let got = read_entry_bytes(&MemDev { data, readable }, &e, 1 << 20).unwrap();
        assert!(got == want);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openrecover_test_{}_{}_{}",
            tag,
            std::process::id(),
            utc_stamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn run(dev: MemDev, entries: &[RecoveredEntry], dest: &Path) -> RecoverSummary {
        let dev: Arc<dyn BlockDevice> = Arc::new(dev);
        recover_entries(
            &dev,
            entries,
            dest,
            true,
            &AtomicBool::new(false),
            &mut |_| {},
        )
    }

    fn report_lines(sum: &RecoverSummary) -> Vec<String> {
        let text = fs::read_to_string(sum.report_path.as_ref().expect("report written")).unwrap();
        assert!(
            text.starts_with('\u{FEFF}'),
            "report must start with a UTF-8 BOM"
        );
        text.trim_start_matches('\u{FEFF}')
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn overwritten_and_damaged_files_are_never_reported_as_intact() {
        let dest = temp_dir("health");
        let mut entries = [
            entry(1, "good.bin", 0, 512),
            entry(2, "reused.bin", 512, 512),
            entry(3, "short.bin", 1024, 512),
        ];
        entries[1].health = FileHealth::Overwritten;
        entries[2].health = FileHealth::PartialOrCorrupted;
        let sum = run(
            MemDev {
                data: vec![0x5Au8; 4096],
                readable: 4096,
            },
            &entries,
            &dest,
        );
        assert_eq!(sum.recovered_intact, 1);
        assert_eq!(sum.recovered_overwritten, 1);
        assert_eq!(sum.recovered_partial, 1);
        let lines = report_lines(&sum);
        assert!(lines[0].ends_with(",sha256,health"), "{}", lines[0]);
        let row = |name: &str| lines.iter().find(|l| l.contains(name)).expect(name);
        assert!(row("good.bin").starts_with("recovered,"));
        assert!(row("reused.bin").starts_with("overwritten,"));
        assert!(row("short.bin").starts_with("partial,"));
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn short_read_is_reported_as_partial_not_recovered() {
        let data = vec![0xABu8; 8192];
        let dest = temp_dir("partial");
        // The device can only deliver the first 3000 bytes of a 4096-byte file.
        let sum = run(
            MemDev {
                data,
                readable: 3000,
            },
            &[
                entry(1, "docs/a.bin", 0, 4096),
                entry(2, "docs/b.bin", 0, 1024),
            ],
            &dest,
        );

        assert_eq!(sum.recovered_partial, 1);
        assert_eq!(sum.recovered_intact, 1);
        let lines = report_lines(&sum);
        assert_eq!(lines.len(), 3, "header + one row per file");
        assert!(lines[1].starts_with("partial,4096,3000,"), "{}", lines[1]);
        assert!(lines[2].starts_with("recovered,1024,1024,"), "{}", lines[2]);
        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn second_recovery_into_same_folder_does_not_overwrite() {
        let mut data = vec![0u8; 4096];
        data[..4].copy_from_slice(b"ONE!");
        data[2048..2052].copy_from_slice(b"TWO!");
        let dest = temp_dir("overwrite");

        let first = run(
            MemDev {
                data: data.clone(),
                readable: usize::MAX,
            },
            &[entry(7, "x/photo.jpg", 0, 4)],
            &dest,
        );
        let second = run(
            MemDev {
                data,
                readable: usize::MAX,
            },
            &[entry(7, "x/photo.jpg", 2048, 4)],
            &dest,
        );

        assert_eq!(first.recovered_intact, 1);
        assert_eq!(second.recovered_intact, 1);
        assert_eq!(fs::read(dest.join("x/photo.jpg")).unwrap(), b"ONE!");
        assert_eq!(fs::read(dest.join("x/photo_7.jpg")).unwrap(), b"TWO!");
        fs::remove_dir_all(&dest).unwrap();
    }

    /// Fails every read that touches `bad`, like a damaged disk area.
    struct BadAreaDev {
        data: Vec<u8>,
        bad: std::ops::Range<u64>,
    }
    impl BlockDevice for BadAreaDev {
        fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let end = (offset + len as u64).min(self.data.len() as u64);
            if offset < self.bad.end && end > self.bad.start {
                return Err(io::Error::other("CRC error"));
            }
            Ok(self.data[offset as usize..end as usize].to_vec())
        }
        fn total_size(&self) -> u64 {
            self.data.len() as u64
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    #[test]
    fn file_over_bad_sector_is_partial_and_the_rest_still_recovers() {
        let dest = temp_dir("badsector");
        let dev: Arc<dyn BlockDevice> = Arc::new(crate::core::device::ResilientDevice::new(
            Arc::new(BadAreaDev {
                data: vec![0x77; 16 * 1024],
                bad: 2048..2560, // inside the first file only
            }),
        ));
        let sum = recover_entries(
            &dev,
            &[entry(1, "a.bin", 0, 4096), entry(2, "b.bin", 8192, 4096)],
            &dest,
            true,
            &AtomicBool::new(false),
            &mut |_| {},
        );

        assert_eq!(sum.recovered_partial, 1);
        assert_eq!(sum.recovered_intact, 1);
        assert_eq!(sum.skipped_errors, 0);
        let lines = report_lines(&sum);
        assert!(lines[1].starts_with("partial,4096,4096,"), "{}", lines[1]);
        assert!(lines[1].contains("1 unreadable sector(s)"), "{}", lines[1]);
        assert!(lines[2].starts_with("recovered,"), "{}", lines[2]);
        let a = fs::read(dest.join("a.bin")).unwrap();
        assert!(a[2048..2560].iter().all(|&b| b == 0));
        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn recovered_file_gets_its_original_modified_time() {
        let dest = temp_dir("mtime");
        let mut e = entry(1, "old.txt", 0, 4);
        e.modified_unix = 1_600_000_000;
        let sum = run(
            MemDev {
                data: b"data".to_vec(),
                readable: usize::MAX,
            },
            &[e],
            &dest,
        );
        assert_eq!(sum.recovered_intact, 1);

        let modified = fs::metadata(dest.join("old.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let secs = modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(secs, 1_600_000_000);
        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn csv_fields_with_commas_and_quotes_are_escaped() {
        assert_eq!(csv_field("plain/path.txt"), "plain/path.txt");
        assert_eq!(csv_field("a,b.txt"), "\"a,b.txt\"");
        assert_eq!(csv_field("say \"hi\".txt"), "\"say \"\"hi\"\".txt\"");
    }

    #[test]
    fn utc_stamp_has_expected_shape() {
        let s = utc_stamp();
        assert_eq!(s.len(), 15);
        assert_eq!(&s[8..9], "-");
        assert!(s.starts_with("20"));
    }
}

#[cfg(test)]
mod verify_tests {
    use super::*;
    use crate::core::types::{FileCategory, FileHealth, FileSystemKind};

    struct Mem(Vec<u8>);
    impl BlockDevice for Mem {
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

    fn at(id: u64, name: &str, offset: u64, size: u64) -> RecoveredEntry {
        RecoveredEntry {
            id,
            rel_path: format!("x/{}", name),
            ext: name.rsplit('.').next().unwrap().into(),
            size,
            modified_unix: 0,
            fs_kind: FileSystemKind::RawCarved,
            health: FileHealth::Intact,
            category: FileCategory::Images,
            source: Default::default(),
            payload: FilePayload::Extents {
                runs: vec![(Some(offset), size)],
                unit_bytes: 1,
                file_size: size,
                compressed: false,
                compression_unit_bytes: 0,
            },
        }
    }

    #[test]
    fn name_only_entries_are_reported_not_written() {
        let dev: Arc<dyn BlockDevice> = Arc::new(Mem(vec![0u8; 4096]));
        let dest =
            std::env::temp_dir().join(format!("openrecover_nameonly_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let mut e = at(1, "old report.docx", 0, 12_345);
        e.health = FileHealth::NameOnly;
        e.payload = FilePayload::Empty;
        let sum = recover_entries(
            &dev,
            &[e],
            &dest,
            true,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(
            (
                sum.recovered_intact,
                sum.recovered_zero_size,
                sum.skipped_errors
            ),
            (0, 0, 0)
        );
        assert!(!dest.join("x").join("old report.docx").exists());
        let report = fs::read_to_string(sum.report_path.unwrap()).unwrap();
        assert!(report.lines().nth(1).unwrap().starts_with("name_only,"));
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn verification_flags_damaged_files_and_writes_hashes() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(4, 4)
            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut disk = png.clone();
        disk.resize(4096, 0);
        disk.extend_from_slice(&[0x11; 2048]); // "photo" whose clusters were reused
        let dev: Arc<dyn BlockDevice> = Arc::new(Mem(disk));
        let dest =
            std::env::temp_dir().join(format!("openrecover_verify_rec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let opts = RecoverOptions {
            separate_trimmed: true,
            verify: true,
            image_decoder: None,
        };
        let sum = recover_entries_with(
            &dev,
            &[
                at(1, "good.png", 0, png.len() as u64),
                at(2, "bad.jpg", 4096, 2048),
                at(3, "notes.bin", 4096, 100),
            ],
            &dest,
            &opts,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(sum.recovered_intact, 3);
        assert_eq!((sum.verified_ok, sum.verified_bad), (1, 1));
        let report = fs::read_to_string(sum.report_path.unwrap()).unwrap();
        let lines: Vec<&str> = report.lines().collect();
        assert!(lines[0].ends_with("error,check,sha256,health"));
        assert!(lines[1].contains(",ok,"), "{}", lines[1]);
        assert!(lines[2].contains("corrupt: not a JPEG"), "{}", lines[2]);
        let mut h = Sha256::new();
        h.update(&png);
        assert_eq!(lines[1].rsplit(',').nth(1), Some(h.finish_hex().as_str()));
        assert_eq!(
            lines[3].rsplit(',').nth(1).unwrap().len(),
            64,
            "unchecked type still hashed"
        );
        let _ = fs::remove_dir_all(&dest);
    }
}

#[cfg(all(test, windows))]
mod long_path_tests {
    use super::*;

    #[test]
    fn forward_slashes_and_dot_dot_are_cleaned_before_the_prefix() {
        assert_eq!(
            to_long_path(Path::new("C:/Restored/./a/../b.jpg")),
            PathBuf::from(r"\\?\C:\Restored\b.jpg")
        );
        assert_eq!(
            to_long_path(Path::new(r"\\server\share\x")),
            PathBuf::from(r"\\?\UNC\server\share\x")
        );
    }
}
