//! Copies a disk, partition or image into a `.img` file, sector by sector.
//!
//! The safest way to work on a failing disk is to read it once, front to back,
//! into an image and then scan the image. Unreadable sectors are written as
//! zeros (via `ResilientDevice`) and their locations are logged next to the image.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::core::device::BlockDevice;

const COPY_BLOCK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ImageSummary {
    pub bytes_written: u64,
    pub total_bytes: u64,
    pub unreadable_sectors: u64,
    pub cancelled: bool,
    pub elapsed_secs: f64,
    /// `<image>.badsectors.txt`, written when any sector could not be read.
    pub bad_sector_log: Option<PathBuf>,
}

/// Copies all of `dev` into a new file at `out` (an existing file is never
/// replaced). `progress(copied, total, unreadable_sectors)` runs after each block.
pub fn create_image(
    dev: &dyn BlockDevice,
    out: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64, u64),
) -> io::Result<ImageSummary> {
    let started = Instant::now();
    let total = dev.total_size();
    let mut file = OpenOptions::new().write(true).create_new(true).open(out)?;
    let mut summary = ImageSummary {
        total_bytes: total,
        ..Default::default()
    };
    // (block start, block end, unreadable sectors in it)
    let mut bad_blocks: Vec<(u64, u64, u64)> = Vec::new();
    let bad_at_start = dev.unreadable_sectors();

    let mut offset = 0u64;
    while offset < total {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            break;
        }
        let len = (COPY_BLOCK as u64).min(total - offset) as usize;
        let before = dev.unreadable_sectors();
        let buf = dev.read_at(offset, len)?;
        if buf.is_empty() {
            break;
        }
        file.write_all(&buf)?;
        let bad = dev.unreadable_sectors() - before;
        if bad > 0 {
            bad_blocks.push((offset, offset + buf.len() as u64, bad));
        }
        offset += buf.len() as u64;
        summary.bytes_written = offset;
        progress(offset, total, dev.unreadable_sectors() - bad_at_start);
    }
    file.sync_all()?;

    summary.unreadable_sectors = dev.unreadable_sectors() - bad_at_start;
    if !bad_blocks.is_empty() {
        let log = bad_sector_log_path(out);
        write_bad_sector_log(&log, &bad_blocks)?;
        summary.bad_sector_log = Some(log);
    }
    summary.elapsed_secs = started.elapsed().as_secs_f64();
    Ok(summary)
}

fn bad_sector_log_path(image: &Path) -> PathBuf {
    let mut name = image.file_name().unwrap_or_default().to_os_string();
    name.push(".badsectors.txt");
    image.with_file_name(name)
}

fn write_bad_sector_log(path: &Path, blocks: &[(u64, u64, u64)]) -> io::Result<()> {
    let mut f = File::create(path)?;
    writeln!(
        f,
        "# Areas with unreadable sectors (filled with zeros in the image)"
    )?;
    writeln!(f, "# start_byte\tend_byte\tunreadable_sectors")?;
    for (start, end, n) in blocks {
        writeln!(f, "{}\t{}\t{}", start, end, n)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::device::ResilientDevice;
    use std::sync::Arc;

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

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "openrecover_img_{}_{}.img",
            tag,
            std::process::id()
        ))
    }

    #[test]
    fn image_is_byte_identical_and_bad_sectors_are_logged() {
        let data: Vec<u8> = (0..6 * 1024 * 1024u32)
            .map(|i| (i % 253) as u8 + 1)
            .collect();
        let bad = 5 * 1024 * 1024..5 * 1024 * 1024 + 1024; // two sectors in block 2
        let dev = ResilientDevice::new(Arc::new(BadAreaDev {
            data: data.clone(),
            bad: bad.clone(),
        }));
        let out = temp_path("copy");
        let _ = std::fs::remove_file(&out);

        let mut calls = 0;
        let sum = create_image(&dev, &out, &AtomicBool::new(false), &mut |_, _, _| {
            calls += 1
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(sum.bytes_written, data.len() as u64);
        assert_eq!(sum.unreadable_sectors, 2);

        let mut expected = data;
        expected[bad.start as usize..bad.end as usize].fill(0);
        assert_eq!(std::fs::read(&out).unwrap(), expected);
        let log = std::fs::read_to_string(sum.bad_sector_log.as_ref().unwrap()).unwrap();
        assert!(log.contains("4194304\t6291456\t2"), "{}", log);

        std::fs::remove_file(sum.bad_sector_log.unwrap()).unwrap();
        std::fs::remove_file(&out).unwrap();
    }

    #[test]
    fn existing_file_is_never_overwritten() {
        let out = temp_path("exists");
        std::fs::write(&out, b"keep me").unwrap();
        let dev = BadAreaDev {
            data: vec![1; 4096],
            bad: 0..0,
        };
        let err = create_image(&dev, &out, &AtomicBool::new(false), &mut |_, _, _| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&out).unwrap(), b"keep me");
        std::fs::remove_file(&out).unwrap();
    }
}
