use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crate::core::device::BlockDevice;
use crate::core::ntfs::lznt1_decompress;
use crate::core::types::{FilePayload, RecoverEvent, RecoverSummary, RecoveredEntry};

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
fn to_long_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let s = abs.to_string_lossy();
    if s.starts_with(r"\\?\") {
        abs
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{}", unc))
    } else {
        PathBuf::from(format!(r"\\?\{}", s))
    }
}

#[cfg(not(windows))]
fn to_long_path(path: &Path) -> PathBuf {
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
                    let decompressed = lznt1_decompress(&raw, compression_unit_bytes as usize)
                        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "LZNT1 error"))?;
                    let take = need.min(decompressed.len());
                    sink(&decompressed[..take])?;
                    *written_so_far += take;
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
                        }
                    }
                }
                Ok(*written_so_far < want_total)
            };

        for &(off_opt, mut cnt) in runs {
            while cnt > 0 && written < want_total {
                let take = cnt.min(cur_cu_rem);
                cur_cu_runs.push((off_opt, take));
                cur_cu_rem -= take;
                cnt -= take;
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
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// `YYYYMMDD-HHMMSS` (UTC) for report file names, without a date crate.
fn utc_stamp() -> String {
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
        "\u{FEFF}status,expected_bytes,written_bytes,source,original_path,saved_to,error\r\n",
    );
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{}\r\n",
            r.status,
            r.expected,
            r.written,
            csv_field(&r.source),
            csv_field(&r.original),
            csv_field(&r.saved),
            csv_field(&r.error),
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
            source: entry.source_desc.clone(),
            original: entry.rel_path.clone(),
            saved: String::new(),
            error: String::new(),
        };

        if entry.size == 0 || matches!(entry.payload, FilePayload::Empty) {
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
            rows.push(row);
        }

        if (idx + 1) % 50 == 0 || idx + 1 == total {
            progress_cb(RecoverEvent::Progress {
                done_files: idx + 1,
                total_files: total,
                bytes_written: summary.bytes_written,
                current_file: entry.name.clone(),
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
            name: rel_path.rsplit('/').next().unwrap().to_string(),
            rel_path: rel_path.to_string(),
            rel_path_lower: rel_path.to_ascii_lowercase(),
            folder_path: String::new(),
            ext: "bin".into(),
            size,
            modified_unix: 0,
            fs_kind: FileSystemKind::RawCarved,
            health: FileHealth::Intact,
            category: FileCategory::Other,
            source_desc: format!("test @ {}", offset),
            payload: FilePayload::Extents {
                runs: vec![(Some(offset), size)],
                unit_bytes: 1,
                file_size: size,
                compressed: false,
                compression_unit_bytes: 0,
            },
        }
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
