//! Shared helpers of the fragmented-file tests (PNG, MP4).

use std::io;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::core::carver::scan_carve;
use crate::core::device::BlockDevice;
use crate::core::recover::read_entry_bytes;
use crate::core::types::{FilePayload, RecoveredEntry};

pub const CL: usize = 4096;

pub struct MemDev(pub Vec<u8>);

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

pub fn junk(seed: u32, n: usize) -> Vec<u8> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 24) as u8
        })
        .collect()
}

pub fn put(disk: &mut [u8], at: usize, data: &[u8]) {
    disk[at..at + data.len()].copy_from_slice(data);
}

pub fn scan(disk: Vec<u8>) -> (Arc<dyn BlockDevice>, Vec<RecoveredEntry>) {
    let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(disk));
    let (entries, _) = scan_carve(&dev, &AtomicBool::new(false), &mut |_| {}).unwrap();
    (dev, entries)
}

pub fn runs(e: &RecoveredEntry) -> Vec<(u64, u64)> {
    match &e.payload {
        FilePayload::Extents { runs, .. } => runs.iter().map(|&(o, l)| (o.unwrap(), l)).collect(),
        _ => unreachable!(),
    }
}

pub fn content(dev: &Arc<dyn BlockDevice>, e: &RecoveredEntry) -> Vec<u8> {
    read_entry_bytes(dev.as_ref(), e, usize::MAX).unwrap()
}
