//! End-to-end checks through the public API only: build a disk image file,
//! scan it the way the app does, recover into a folder and compare bytes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use openrecover::core::device::{inspect_image_file, open_device_reader};
use openrecover::core::lost_partitions::{as_devices, find_lost_partitions};
use openrecover::core::recover::recover_entries;
use openrecover::core::run_scan;
use openrecover::core::session::{load_session, save_session};
use openrecover::core::types::{
    local_utc_offset_secs, BusKind, DeviceInfo, FileHealth, FileSystemKind, RecoveredEntry,
    ScanEvent, ScanMode,
};

const SECTOR: usize = 512;
const MIB: usize = 1024 * 1024;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p =
            std::env::temp_dir().join(format!("openrecover_e2e_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Checksum of an 8.3 name, stored in every LFN entry of that file.
fn sfn_checksum(name: &[u8; 11]) -> u8 {
    name.iter()
        .fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// Deterministic, non-repeating test content.
fn content(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u32).wrapping_mul(31).wrapping_add(seed as u32) as u8 | 1)
        .collect()
}

/// A FAT32 volume (1 sector per cluster) with two deleted files:
/// `REPORT.DOC` spanning 3 clusters, and `photo-from-holiday.jpg` with an LFN.
fn fat32_volume() -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let mut v = vec![0u8; 128 * SECTOR];
    v[11..13].copy_from_slice(&512u16.to_le_bytes());
    v[13] = 1;
    v[14..16].copy_from_slice(&2u16.to_le_bytes()); // reserved
    v[16] = 1; // FATs
    v[32..36].copy_from_slice(&128u32.to_le_bytes()); // total sectors
    v[36..40].copy_from_slice(&2u32.to_le_bytes()); // FAT size
    v[44..48].copy_from_slice(&2u32.to_le_bytes()); // root cluster
    v[82..90].copy_from_slice(b"FAT32   ");
    v[510] = 0x55;
    v[511] = 0xAA;
    let cluster = |c: usize| (4 + c - 2) * SECTOR; // data starts after 2 reserved + 2 FAT sectors

    let doc = content(7, 3 * SECTOR - 100);
    v[cluster(10)..cluster(10) + doc.len()].copy_from_slice(&doc);
    let jpg = content(42, 700);
    v[cluster(20)..cluster(20) + jpg.len()].copy_from_slice(&jpg);

    let root = cluster(2);
    let sfn = |name: &[u8; 11], first: u16, size: u32, date: u16| {
        let mut e = [0u8; 32];
        e[..11].copy_from_slice(name);
        e[11] = 0x20;
        e[22..24].copy_from_slice(&0x6000u16.to_le_bytes()); // 12:00:00
        e[24..26].copy_from_slice(&date.to_le_bytes());
        e[26..28].copy_from_slice(&first.to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e
    };
    // 2020-06-15: ((2020-1980) << 9) | (6 << 5) | 15
    let date = (40 << 9) | (6 << 5) | 15;
    v[root..root + 32].copy_from_slice(&sfn(b"\xE5EPORT  DOC", 10, doc.len() as u32, date));

    // LFN "photo-from-holiday.jpg" = 22 chars -> 2 LFN entries (13 chars each).
    let name: Vec<u16> = "photo-from-holiday.jpg"
        .encode_utf16()
        .chain([0, 0xFFFF, 0xFFFF, 0xFFFF])
        .collect();
    let slots = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    for (k, part) in [(1usize, &name[13..26]), (0usize, &name[0..13])] {
        let mut e = [0u8; 32];
        e[0] = 0xE5;
        e[11] = 0x0F;
        e[13] = sfn_checksum(b"PHOTO-~1JPG"); // name before the delete
        for (i, u) in part.iter().enumerate() {
            e[slots[i]..slots[i] + 2].copy_from_slice(&u.to_le_bytes());
        }
        let at = root + 32 + (1 - k) * 32;
        v[at..at + 32].copy_from_slice(&e);
    }
    v[root + 96..root + 128].copy_from_slice(&sfn(b"\xE5HOTO-~1JPG", 20, jpg.len() as u32, date));

    (
        v,
        vec![
            ("EPORT.DOC".to_string(), doc),
            ("photo-from-holiday.jpg".to_string(), jpg),
        ],
    )
}

fn scan(device: &DeviceInfo, mode: ScanMode) -> Vec<RecoveredEntry> {
    match run_scan(device, mode, &AtomicBool::new(false), &mut |_| {}) {
        ScanEvent::Finished { entries, .. } => entries,
        ScanEvent::Failed(e) => panic!("scan failed: {}", e),
        ScanEvent::Progress { .. } => unreachable!(),
    }
}

fn recover_all(device: &DeviceInfo, entries: &[RecoveredEntry], dest: &Path) {
    let dev = open_device_reader(device).unwrap();
    let sum = recover_entries(
        &dev,
        entries,
        dest,
        true,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    assert_eq!(sum.recovered_intact, entries.len(), "{:?}", sum);
    assert!(sum.report_path.is_some());
}

/// Finds a recovered file by name anywhere under `dir`.
fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()? {
        let p = e.ok()?.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(name))
        {
            return Some(p);
        }
    }
    None
}

#[test]
fn fat32_image_deleted_files_recover_byte_identical() {
    let tmp = TempDir::new("fat32");
    let (vol, files) = fat32_volume();
    let img = tmp.0.join("usb.img");
    fs::write(&img, &vol).unwrap();

    let device = inspect_image_file(&img).unwrap().remove(0);
    assert_eq!(device.fs_kind, FileSystemKind::Fat32);
    let entries = scan(&device, ScanMode::QuickTree);
    assert_eq!(
        entries.len(),
        2,
        "{:?}",
        entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
    );
    assert!(entries.iter().all(|e| e.health == FileHealth::Intact));

    let out = tmp.0.join("out");
    recover_all(&device, &entries, &out);
    for (name, bytes) in &files {
        let path = find_file(&out, name).unwrap_or_else(|| panic!("{} not recovered", name));
        assert_eq!(&fs::read(&path).unwrap(), bytes, "{}", name);
        // 2020-06-15 12:00 (FAT local time stored as-is)
        let mtime = fs::metadata(&path).unwrap().modified().unwrap();
        let secs = mtime
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        // FAT stores local time: 12:00 on this machine's clock, as UTC.
        let expected = 1_592_222_400 - local_utc_offset_secs();
        assert_eq!(secs as i64, expected, "{}", name);
    }
}

#[test]
fn combined_scan_of_partitioned_disk_finds_named_files() {
    // Regression: Combined mode on a whole disk only carved and never read the
    // partitions' file systems, so files lost their names and folders.
    let tmp = TempDir::new("combined");
    let (vol, files) = fat32_volume();
    let mut disk = vec![0u8; 4 * MIB];
    let start_lba = (MIB / SECTOR) as u32;
    disk[446 + 4] = 0x0C; // FAT32 LBA
    disk[446 + 8..446 + 12].copy_from_slice(&start_lba.to_le_bytes());
    disk[446 + 12..446 + 16].copy_from_slice(&((vol.len() / SECTOR) as u32).to_le_bytes());
    disk[510] = 0x55;
    disk[511] = 0xAA;
    disk[MIB..MIB + vol.len()].copy_from_slice(&vol);
    let img = tmp.0.join("disk.img");
    fs::write(&img, &disk).unwrap();

    let device = inspect_image_file(&img).unwrap().remove(0);
    assert_eq!(device.fs_kind, FileSystemKind::Fat32); // the partition itself
    let whole = DeviceInfo {
        fs_kind: FileSystemKind::Unknown,
        base_offset: 0,
        part_length: 0,
        total_bytes: disk.len() as u64,
        ..device
    };
    let entries = scan(&whole, ScanMode::Combined);
    for (name, bytes) in &files {
        let e = entries
            .iter()
            .find(|e| e.name().ends_with(name.as_str()))
            .unwrap_or_else(|| panic!("{} not found by name", name));
        let dev = open_device_reader(&whole).unwrap();
        let got = openrecover::core::recover::read_entry_bytes(dev.as_ref(), e, 1 << 20).unwrap();
        assert_eq!(&got, bytes, "{}", name);
    }
}

/// `fat32_volume` with its two files undeleted: names restored and FAT chains
/// written, like the files on a partition whose table entry was lost.
fn fat32_volume_live() -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let (mut v, files) = fat32_volume();
    let root = (4 + 2 - 2) * SECTOR;
    v[root] = b'R';
    v[root + 32] = 0x42; // last LFN piece, sequence 2
    v[root + 64] = 0x01;
    v[root + 96] = b'P';
    let fat = 2 * SECTOR;
    for (c, next) in [
        (2u32, 0x0FFF_FFFFu32),
        (10, 11),
        (11, 12),
        (12, 0x0FFF_FFFF),
        (20, 21),
        (21, 0x0FFF_FFFF),
    ] {
        v[fat + c as usize * 4..fat + c as usize * 4 + 4].copy_from_slice(&next.to_le_bytes());
    }
    let files = files
        .into_iter()
        .map(|(n, b)| {
            (
                if n == "EPORT.DOC" {
                    "REPORT.DOC".to_string()
                } else {
                    n
                },
                b,
            )
        })
        .collect();
    (v, files)
}

#[test]
fn files_of_a_lost_partition_are_recovered_even_if_never_deleted() {
    // TestDisk's main use: the partition table entry is gone, the files are not.
    let tmp = TempDir::new("lost_live");
    let (vol, files) = fat32_volume_live();
    let mut disk = vec![0u8; 4 * MIB];
    disk[MIB..MIB + vol.len()].copy_from_slice(&vol);
    let img = tmp.0.join("table_gone.img");
    fs::write(&img, &disk).unwrap();

    let whole = inspect_image_file(&img).unwrap().remove(0);
    let reader = open_device_reader(&whole).unwrap();
    let found =
        find_lost_partitions(reader.as_ref(), &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    let part = as_devices(&whole, &found, false).remove(0);
    let entries = scan(&part, ScanMode::QuickTree);
    assert_eq!(
        entries.len(),
        2,
        "{:?}",
        entries.iter().map(|e| e.name()).collect::<Vec<_>>()
    );
    assert!(entries.iter().all(|e| e.health == FileHealth::Existing));

    let out = tmp.0.join("out");
    recover_all(&part, &entries, &out);
    for (name, bytes) in &files {
        let path = find_file(&out, name).unwrap_or_else(|| panic!("{} not recovered", name));
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", name);
    }
}

#[test]
fn lost_partition_is_found_and_its_files_recovered() {
    let tmp = TempDir::new("lost");
    let (vol, files) = fat32_volume();
    let mut disk = vec![0u8; 4 * MIB]; // no MBR / GPT at all
    disk[MIB..MIB + vol.len()].copy_from_slice(&vol);
    let img = tmp.0.join("wiped.img");
    fs::write(&img, &disk).unwrap();

    let whole = DeviceInfo {
        id: "img:wiped".into(),
        display_name: "wiped.img".into(),
        mount_point: None,
        volume_label: String::new(),
        fs_kind: FileSystemKind::Unknown,
        bus_kind: BusKind::ImageFile,
        is_removable: true,
        is_physical_partition: false,
        total_bytes: disk.len() as u64,
        free_bytes: 0,
        sector_size: 512,
        base_offset: 0,
        part_length: 0,
        raw_device_path: img.to_string_lossy().to_string(),
        physical_disk_number: None,
    };
    assert!(scan(&whole, ScanMode::QuickTree).is_empty());

    let reader = open_device_reader(&whole).unwrap();
    let found =
        find_lost_partitions(reader.as_ref(), &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].offset, MIB as u64);

    let part = as_devices(&whole, &found, false).remove(0);
    let entries = scan(&part, ScanMode::QuickTree);
    assert_eq!(entries.len(), 2);
    let out = tmp.0.join("out");
    recover_all(&part, &entries, &out);
    for (name, bytes) in &files {
        assert_eq!(&fs::read(find_file(&out, name).unwrap()).unwrap(), bytes);
    }
}

#[test]
fn deep_scan_carves_files_from_raw_image_and_session_round_trips() {
    let tmp = TempDir::new("carve");
    let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    png.extend_from_slice(&[0u8; 13 + 4]);
    png.extend_from_slice(&(5000u32).to_be_bytes());
    png.extend_from_slice(b"IDAT");
    png.extend_from_slice(&content(9, 5000));
    png.extend_from_slice(&[0u8; 4]);
    png.extend_from_slice(b"\x00\x00\x00\x00IEND\xAE\x42\x60\x82");
    let mut pdf = b"%PDF-1.7\n".to_vec();
    pdf.extend_from_slice(&content(3, 3000));
    pdf.extend_from_slice(b"\n%%EOF\n");

    let mut disk = vec![0u8; 2 * MIB];
    disk[64 * 1024..64 * 1024 + png.len()].copy_from_slice(&png);
    disk[MIB..MIB + pdf.len()].copy_from_slice(&pdf);
    let img = tmp.0.join("raw.img");
    fs::write(&img, &disk).unwrap();

    let device = inspect_image_file(&img).unwrap().remove(0);
    let entries = scan(&device, ScanMode::DeepCarve);
    let exts: Vec<_> = entries.iter().map(|e| e.ext.as_str()).collect();
    assert_eq!(exts, ["png", "pdf"]);

    // Save, reopen, and recover from the reopened scan.
    let saved = tmp.0.join("raw.orscan");
    save_session(&saved, &device, 1.0, &[], &entries).unwrap();
    let session = load_session(&saved).unwrap();
    assert_eq!(session.entries.len(), 2);

    let out = tmp.0.join("out");
    recover_all(&session.device, &session.entries, &out);
    assert_eq!(
        fs::read(find_file(&out, "carved_000001.png").unwrap()).unwrap(),
        png
    );
    assert_eq!(
        fs::read(find_file(&out, "carved_000002.pdf").unwrap()).unwrap(),
        pdf
    );
}

#[test]
fn free_space_map_of_fat32_marks_live_clusters_and_metadata() {
    use openrecover::core::freespace::AllocMap;
    let tmp = TempDir::new("freemap");
    let (vol, _) = fat32_volume_live();
    let img = tmp.0.join("vol.img");
    fs::write(&img, &vol).unwrap();
    let dev_info = inspect_image_file(&img).unwrap().remove(0);
    let dev = open_device_reader(&dev_info).unwrap();
    let map = AllocMap::build(&dev, FileSystemKind::Fat32).expect("FAT32 allocation");
    let cluster = |c: u64| (4 + c - 2) * SECTOR as u64;
    assert!(map.is_used(0), "boot sector / FAT are metadata");
    assert!(map.is_used(cluster(2)), "root directory");
    assert!(
        map.is_used(cluster(11)) && map.is_used(cluster(21)),
        "live files"
    );
    assert!(
        !map.is_used(cluster(15)) && !map.is_used(cluster(30)),
        "free clusters"
    );
}

/// Runs the command line tool; gives its exit code and all it printed.
fn cli(args: &[&str]) -> (i32, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_openrecover-cli"))
        .args(args)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[test]
fn command_line_mistakes_are_said_and_not_guessed() {
    let tmp = TempDir::new("cli_args");
    let img = tmp.0.join("disk.img");
    fs::write(&img, fat32_volume().0).unwrap();
    let img = img.to_str().unwrap();

    assert_eq!(cli(&["--help"]).0, 0);
    for args in [
        &[][..],
        &["scna", img],
        &["scan"],
        &["scan", img, "--mode"],
        &["scan", img, "--mode", "deep"],
        &["scan", img, "--ot", "x"],
        &["scan", img, "--partition", "2"],
        &["scan", img, "--partition", "0"],
        &["scan", "", "--mode", "quick"],
        &["scan", r"\\"],
        &["image", img, "x.img", "--retries"],
    ] {
        let (code, text) = cli(args);
        assert_eq!(code, 1, "{args:?}: {text}");
        assert!(text.contains("Error: "), "{args:?}: {text}");
    }
    // An image is not written over itself.
    let before = fs::read(img).unwrap();
    assert_eq!(cli(&["image", img, img, "--force"]).0, 3);
    assert_eq!(fs::read(img).unwrap(), before);
}

#[test]
fn each_partition_of_an_image_can_be_scanned() {
    let tmp = TempDir::new("cli_parts");
    let (vol, _) = fat32_volume();
    let mut disk = vec![0u8; 4 * MIB];
    for (i, start) in [1usize, 2].into_iter().enumerate() {
        let e = 446 + i * 16;
        disk[e + 4] = 0x0C;
        disk[e + 8..e + 12].copy_from_slice(&((start * MIB / SECTOR) as u32).to_le_bytes());
        disk[e + 12..e + 16].copy_from_slice(&((vol.len() / SECTOR) as u32).to_le_bytes());
        disk[start * MIB..start * MIB + vol.len()].copy_from_slice(&vol);
    }
    disk[510..512].copy_from_slice(&[0x55, 0xAA]);
    // The files of the second one are called otherwise.
    let name = 2 * MIB + 4 * SECTOR + 1;
    assert_eq!(&disk[name..name + 5], b"EPORT");
    disk[name..name + 5].copy_from_slice(b"ESULT");
    let img = tmp.0.join("two.img");
    fs::write(&img, &disk).unwrap();
    let img = img.to_str().unwrap();

    let (code, text) = cli(&["scan", img]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("2 partitions") && text.contains("EPORT.DOC"),
        "{text}"
    );
    let (_, text) = cli(&["scan", img, "--partition", "2"]);
    assert!(
        text.contains("ESULT.DOC") && !text.contains("EPORT.DOC"),
        "{text}"
    );
}
