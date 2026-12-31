use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use openrecover::core::device::{
    bitlocker_device, enumerate_devices, inspect_image_file, is_bitlocker_volume, locate_folder,
    open_device_for_imaging, open_device_reader, open_path, raid_device, trims_deleted_data,
    volume_read_blocked, write_risk, WriteRisk,
};
use openrecover::core::imaging::{create_image, ImageOptions};
use openrecover::core::lost_partitions::{as_devices, find_lost_partitions, probe_at};
use openrecover::core::ptbackup::backup_partition_table;
use openrecover::core::raid;
use openrecover::core::recover::{recover_entries_with, RecoverOptions};
use openrecover::core::resume;
use openrecover::core::run_scan_resumable;
use openrecover::core::session::save_session;
use openrecover::core::shadow;
use openrecover::core::types::{
    format_bytes, BusKind, DeviceInfo, FileCategory, FileSystemKind, RecoverEvent, ScanEvent,
    ScanMode, ScanOptions,
};

fn print_usage() {
    println!("OpenRecover CLI v{}", env!("CARGO_PKG_VERSION"));
    println!("Usage:");
    println!("  openrecover-cli list");
    println!("  openrecover-cli scan <source> [--mode quick|carve|combined] [--at <offset>] [--filter <substr>] [--out <dest_dir>] [--save <scan.orscan>]");
    println!("        [--partition <number>]  of a disk image with several partitions (the first otherwise)");
    println!("        [--include-existing]  also list files that are not deleted (lost / RAW partitions)");
    println!("        [--types photos,docs,media,archives,code,other]  deep scan only these kinds");
    println!("        [--free-space]  deep scan skips space used by existing files");
    println!("        [--names]  NTFS / ext4: also list names left in folder indexes (data gone)");
    println!("        [--snapshot]  read a drive Windows won't read raw (BitLocker) through a temporary shadow copy");
    println!("        [--bitlocker <password or recovery key>]  unlock a locked BitLocker volume and scan it decrypted");
    println!("        [--verify]  open each recovered file to check it, SHA-256 in the report");
    println!("        [--old-records]  NTFS, FAT32, exFAT: also find files from before a format; APFS: deleted files in old tree nodes; ReFS: deleted files anywhere on the drive (reads the whole drive)");
    println!("        [--low-power]  scan with fewer threads: slower, less CPU");
    println!("        [--resume]  continue an interrupted carve / combined scan of the same drive and options");
    println!(
        r"                    (progress is saved every ~30 s under %LOCALAPPDATA%\OpenRecover\resume, or"
    );
    println!("                    ~/.local/state/openrecover/resume; not for --snapshot scans; kept for 30 days)");
    println!("        [--resume-dir <folder>]  keep that progress elsewhere; needed when the folder above");
    println!("                    is on the drive being scanned (nothing is written there then)");
    println!(
        r"  (<source> can also be a folder such as C:\Users\me\Desktop: its drive is scanned, results limited to it)"
    );
    println!(
        r"  (shadow copies are listed by their device path, e.g. \\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy3)"
    );
    println!("  (<source> can be a virtual RAID of disks or images: raid0:<chunk>:<a>,<b>  raid1:<a>,<b>");
    println!(
        "   raid5:<chunk>:<ls|la|rs|ra>:<a>,<b>,<c>  span:<a>,<b>  with 'missing' for a lost disk,"
    );
    println!("   e.g. raid5:64k:ls:d1.img,d2.img,missing; or md:<a>,<b>,<c> reads Linux / NAS md superblocks)");
    println!("  openrecover-cli find-partitions <source>");
    println!("  openrecover-cli backup-table <source> <out.txt> [--search]");
    println!(
        "        saves the partition table (+ .bin of the raw sectors); never writes to the disk"
    );
    println!(
        "  openrecover-cli image <source> <output.img> [--bitlocker <password or recovery key>]"
    );
    println!("Examples:");
    println!("  openrecover-cli list");
    println!("  openrecover-cli scan C: --mode quick --filter AppData/Roaming --out D:\\Restored");
    println!("  openrecover-cli scan sdcard.img --mode combined --out D:\\SD_Out");
    println!("  openrecover-cli find-partitions phys:1");
    println!("  openrecover-cli scan phys:1 --at 1048576 --out D:\\Lost_Partition");
    println!("  openrecover-cli scan E: --mode carve --types photos,media --out D:\\Photos");
    println!("  openrecover-cli image phys:1 E:\\failing_disk.img --retries 3");
}

fn fail(msg: &str, code: i32) -> ! {
    eprintln!("Error: {}", msg);
    shadow::delete_temp_snapshots();
    std::process::exit(code);
}

/// The whole image file as one raw device (no partition parsing).
fn whole_image(path: &Path) -> DeviceInfo {
    let size = std::fs::metadata(path)
        .map(|m| m.len())
        .unwrap_or_else(|e| fail(&format!("Cannot open {}: {}", path.display(), e), 1));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    DeviceInfo {
        id: format!("img:{}", path.display()),
        display_name: format!("{} ({})", name, format_bytes(size)),
        mount_point: None,
        volume_label: name,
        fs_kind: FileSystemKind::Unknown,
        bus_kind: BusKind::ImageFile,
        is_removable: true,
        is_physical_partition: false,
        total_bytes: size,
        free_bytes: 0,
        sector_size: 512,
        base_offset: 0,
        part_length: 0,
        raw_device_path: path.to_string_lossy().to_string(),
        physical_disk_number: None,
    }
}

/// Resolves `src` to a device: an image file, or an id / mount point / raw path
/// from `list`. With `whole`, an image file is opened as one raw device instead
/// of its first partition.
/// `partition` picks one of an image's partitions (from 1).
fn resolve_source(src: &str, whole: bool, partition: Option<usize>) -> DeviceInfo {
    if let Some(members) = src.strip_prefix("md:") {
        let paths: Vec<String> = members.split(',').map(str::to_string).collect();
        let spec = raid::detect_md(&paths, &open_path).unwrap_or_else(|e| fail(&e, 1));
        println!("Linux md array: {}", spec.to_spec());
        return raid_device(&spec).unwrap_or_else(|e| fail(&e.to_string(), 2));
    }
    if raid::is_raid_id(src) {
        let spec = raid::RaidSpec::parse(src).unwrap_or_else(|e| fail(&e, 1));
        return raid_device(&spec).unwrap_or_else(|e| fail(&e.to_string(), 2));
    }
    let p = PathBuf::from(src);
    if p.is_file() {
        if whole {
            return whole_image(&p);
        }
        let imgs = inspect_image_file(&p)
            .unwrap_or_else(|e| fail(&format!("Failed to open disk image: {}", e), 1));
        if imgs.len() > 1 && partition.is_none() {
            eprintln!("This image has {} partitions:", imgs.len());
            for (i, p) in imgs.iter().enumerate() {
                eprintln!("  {}: {}", i + 1, p.display_name);
            }
            eprintln!("Taking the first; choose another with --partition <number>.");
        }
        let n = partition.unwrap_or(1);
        return n
            .checked_sub(1)
            .and_then(|i| imgs.into_iter().nth(i))
            .unwrap_or_else(|| fail(&format!("The image has no partition {n}"), 1));
    }
    if partition.is_some() {
        fail("--partition only applies to disk images; use the id of the partition from `list`, or --at", 1);
    }
    let norm = src.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    if norm.is_empty() && src != "/" {
        fail(&format!("Not a drive or image: \"{src}\""), 1);
    }
    let wants_shadow = norm.starts_with("vss:") || norm.contains("shadowcopy");
    all_devices(wants_shadow)
        .into_iter()
        .find(|d| {
            d.id.to_ascii_lowercase() == norm
                || d.raw_device_path.to_ascii_lowercase() == norm
                || d.mount_point
                    .as_deref()
                    .is_some_and(|m| m.trim_end_matches(['\\', '/']).to_ascii_lowercase() == norm)
        })
        .unwrap_or_else(|| fail(&format!("Device not found: {}", src), 1))
}

fn find_partitions_cmd(src: &str) {
    let parent = resolve_source(src, true, None);
    let dev = open_device_reader(&parent).unwrap_or_else(|e| fail(&e.to_string(), 2));
    println!("Searching {} for lost partitions...", parent.display_name);
    let cancel = AtomicBool::new(false);
    let found = find_lost_partitions(dev.as_ref(), &cancel, &mut |frac, n| {
        eprint!("\r  {:>5.1}% | found={}   ", frac * 100.0, n);
    })
    .unwrap_or_else(|e| fail(&e.to_string(), 2));
    eprintln!();
    if found.is_empty() {
        println!("No NTFS / FAT32 / exFAT boot sectors found.");
        return;
    }
    for p in &found {
        println!(
            "  offset {:>14} | {:<6} | {:>10} | {}",
            p.offset,
            p.fs_kind,
            format_bytes(p.size),
            if p.from_backup {
                "from backup boot sector"
            } else {
                ""
            }
        );
    }
    println!("Scan one with: openrecover-cli scan {} --at <offset>", src);
}

/// Refuses to write onto the source; warns when that cannot be told.
fn guard_write(source: &DeviceInfo, path: &Path, action: &str) {
    match write_risk(source, path) {
        WriteRisk::Safe => {}
        WriteRisk::SourceVolume => fail(
            &format!(
                "Refusing to {action} onto the source disk: {}",
                path.display()
            ),
            3,
        ),
        WriteRisk::Unknown => eprintln!(
            "Warning: can't tell whether {} is on the source disk. If it is, writing there can \
             overwrite deleted files.",
            path.display()
        ),
    }
}

/// Where this scan saves its progress: never on the drive being scanned.
fn checkpoint_config(
    device: &DeviceInfo,
    chosen: Option<&Path>,
    resume: bool,
) -> Option<resume::ResumeConfig> {
    if let Some(dir) = chosen {
        guard_write(device, dir, "save scan progress");
        return Some(resume::ResumeConfig {
            dir: resume::chosen_dir(dir),
            resume,
            interval: resume::DEFAULT_INTERVAL,
        });
    }
    let cfg = resume::ResumeConfig::in_state_dir(resume)?;
    if write_risk(device, &cfg.dir) == WriteRisk::Safe {
        return Some(cfg);
    }
    eprintln!(
        "Note: progress is not saved, because {} is (or may be) on the drive being scanned. \
         Add --resume-dir <folder on another drive> to make this scan resumable.",
        cfg.dir.display()
    );
    None
}

/// Saves the disk's partition layout; with `--search` also runs a lost
/// partition search and lists what it finds in the report.
fn backup_table_cmd(src: &str, out: &str, search: bool) {
    let parent = resolve_source(src, true, None);
    guard_write(&parent, Path::new(out), "save the partition table");
    let dev = open_device_reader(&parent).unwrap_or_else(|e| fail(&e.to_string(), 2));
    let lost = if search {
        eprintln!("Searching {} for lost partitions...", parent.display_name);
        let found = find_lost_partitions(dev.as_ref(), &AtomicBool::new(false), &mut |frac, n| {
            eprint!("\r  {:>5.1}% | found={}   ", frac * 100.0, n);
        })
        .unwrap_or_else(|e| fail(&e.to_string(), 2));
        eprintln!();
        found
    } else {
        Vec::new()
    };
    let b = backup_partition_table(dev.as_ref(), &parent.display_name, &lost, Path::new(out))
        .unwrap_or_else(|e| fail(&e.to_string(), 2));
    println!(
        "Partition table: {} ({} partitions{})",
        b.table,
        b.partitions,
        if lost.is_empty() {
            String::new()
        } else {
            format!(", {} lost partitions found", lost.len())
        }
    );
    println!("Report:  {}", b.report.display());
    println!("Sectors: {}", b.sectors.display());
}

fn image_cmd(args: &[String]) {
    let (src, out) = (&args[2], &args[3]);
    let mut opts = ImageOptions::default();
    let mut bitlocker: Option<String> = None;
    let mut i = 4;
    while i < args.len() {
        match args[i].as_str() {
            "--retries" if i + 1 < args.len() => {
                opts.retries = args[i + 1]
                    .parse()
                    .unwrap_or_else(|_| fail("--retries needs a number", 1));
                i += 1;
            }
            "--resume" => opts.resume = true,
            "--force" => opts.force = true,
            "--bitlocker" if i + 1 < args.len() => {
                bitlocker = Some(args[i + 1].clone());
                i += 1;
            }
            opt @ ("--retries" | "--bitlocker") => fail(&format!("{opt} needs a value"), 1),
            other => fail(&format!("Unknown image option: {}", other), 1),
        }
        i += 1;
    }
    if opts.resume && opts.force {
        fail("--resume and --force cannot be used together", 1);
    }
    let mut source = resolve_source(src, true, None);
    // A decrypted copy of a BitLocker volume.
    if let Some(secret) = &bitlocker {
        source = bitlocker_device(&source, secret).unwrap_or_else(|e| fail(&e.to_string(), 2));
    }
    let out = PathBuf::from(out);
    guard_write(&source, &out, "write the image");
    let dev = open_device_for_imaging(&source).unwrap_or_else(|e| fail(&e.to_string(), 2));
    println!("Imaging {} -> {}", source.display_name, out.display());
    println!(
        "Map file: {}",
        openrecover::core::imaging::map_path(&out).display()
    );
    let cancel = AtomicBool::new(false);
    let mut announced_resume = false;
    let sum = create_image(dev.as_ref(), &out, &opts, &cancel, &mut |p| {
        if p.resumed && !announced_resume {
            announced_resume = true;
            eprintln!(
                "Continuing an earlier run: {} already copied, {} marked unreadable",
                format_bytes(p.good_bytes),
                format_bytes(p.bad_bytes)
            );
        }
        let pass = match p.pass {
            1 => "1/3 copy".to_string(),
            2 => "2/3 skipped areas".to_string(),
            _ => format!("3/3 retry {}/{}", p.retry_round, p.retries),
        };
        eprint!(
            "\r  pass {} | good {} | bad {} | left {} | {}/s | {} slow   ",
            pass,
            format_bytes(p.good_bytes),
            format_bytes(p.bad_bytes),
            format_bytes(p.remaining_bytes),
            format_bytes(p.speed_bps as u64),
            p.slow_events
        );
    })
    .unwrap_or_else(|e| {
        eprintln!();
        fail(&e.to_string(), 2)
    });
    eprintln!();
    println!(
        "Image {}: {} in {:.1}s",
        if sum.complete() {
            "finished"
        } else {
            "stopped (partial)"
        },
        out.display(),
        sum.elapsed_secs
    );
    println!(
        "  read: {} of {}   unreadable: {} ({} sectors, zeros in the image)",
        format_bytes(sum.good_bytes),
        format_bytes(sum.total_bytes),
        format_bytes(sum.bad_bytes),
        sum.unreadable_sectors
    );
    if sum.remaining_bytes > 0 {
        println!(
            "  not read yet: {}; run the same command again to continue",
            format_bytes(sum.remaining_bytes)
        );
    }
    if sum.slow_events > 0 {
        println!("  slow reads: {} (listed in the map)", sum.slow_events);
    }
    println!("  map: {}", sum.map_path.display());
}

fn scan_cmd(args: &[String]) {
    let src = &args[2];
    let mut mode = ScanMode::QuickTree;
    let mut filter: Option<String> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut at: Option<u64> = None;
    let mut save_to: Option<PathBuf> = None;
    let mut opts = ScanOptions::default();
    let mut verify = false;
    let mut snapshot = false;
    let mut bitlocker: Option<String> = None;
    let mut resume_flag = false;
    let mut resume_dir: Option<PathBuf> = None;

    let mut partition: Option<usize> = None;

    const WITH_VALUE: [&str; 9] = [
        "--mode",
        "--bitlocker",
        "--types",
        "--filter",
        "--out",
        "--resume-dir",
        "--save",
        "--at",
        "--partition",
    ];
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            opt if WITH_VALUE.contains(&opt) && i + 1 >= args.len() => {
                fail(&format!("{opt} needs a value"), 1)
            }
            "--partition" => {
                partition = Some(
                    args[i + 1]
                        .parse()
                        .unwrap_or_else(|_| fail("--partition expects a number", 1)),
                );
                i += 2;
            }
            "--mode" => {
                mode = match args[i + 1].as_str() {
                    "carve" => ScanMode::DeepCarve,
                    "combined" => ScanMode::Combined,
                    "quick" => ScanMode::QuickTree,
                    other => fail(
                        &format!("Unknown --mode: {other} (quick, carve or combined)"),
                        1,
                    ),
                };
                i += 2;
            }
            "--include-existing" => {
                opts.include_existing = true;
                i += 1;
            }
            "--free-space" => {
                opts.free_space_only = true;
                i += 1;
            }
            "--old-records" => {
                opts.old_records = true;
                i += 1;
            }
            "--names" => {
                opts.index_names = true;
                i += 1;
            }
            "--snapshot" => {
                snapshot = true;
                i += 1;
            }
            "--bitlocker" => {
                bitlocker = Some(args[i + 1].clone());
                i += 2;
            }
            "--low-power" => {
                openrecover::core::set_low_power(true);
                i += 1;
            }
            "--verify" => {
                verify = true;
                i += 1;
            }
            "--resume" => {
                resume_flag = true;
                i += 1;
            }
            "--types" => {
                let cats = args[i + 1]
                    .split(',')
                    .map(|t| match t.trim().to_ascii_lowercase().as_str() {
                        "photos" | "images" => FileCategory::Images,
                        "docs" | "documents" => FileCategory::Documents,
                        "media" | "video" | "audio" => FileCategory::VideosAudio,
                        "archives" => FileCategory::Archives,
                        "code" => FileCategory::CodeConfig,
                        "other" => FileCategory::Other,
                        other => fail(&format!("Unknown --types value: {}", other), 1),
                    })
                    .collect();
                opts.carve_categories = Some(cats);
                i += 2;
            }
            "--filter" => {
                filter = Some(args[i + 1].to_ascii_lowercase().replace('\\', "/"));
                i += 2;
            }
            "--out" => {
                out_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--resume-dir" => {
                resume_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--save" => {
                save_to = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--at" => {
                at = Some(
                    args[i + 1]
                        .parse()
                        .unwrap_or_else(|_| fail("--at expects a byte offset", 1)),
                );
                i += 2;
            }
            other => fail(&format!("Unknown scan option: {other}"), 1),
        }
    }

    // A folder (not a drive root) as source: scan its drive, keep that subtree.
    let folder_source = if at.is_none() && Path::new(src).is_dir() {
        // `C:` alone means the drive, not the folder last used on it.
        let path = match Path::new(src).components().next() {
            Some(std::path::Component::Prefix(_)) => PathBuf::from(src),
            _ => std::path::absolute(src).unwrap_or_else(|_| PathBuf::from(src)),
        };
        let mut drives = enumerate_devices();
        locate_folder(&drives, &path)
            .filter(|(_, rel)| !rel.is_empty())
            .map(|(idx, rel)| (drives.swap_remove(idx), rel))
    } else {
        None
    };
    let folder = folder_source.as_ref().map(|(_, rel)| rel.clone());

    let device = match (at, folder_source) {
        (None, Some((drive, _))) => drive,
        (None, None) => resolve_source(src, false, partition),
        (Some(offset), _) => {
            // A partition found by `find-partitions`: read the parent at that offset.
            let parent = resolve_source(src, true, None);
            let dev = open_device_reader(&parent).unwrap_or_else(|e| fail(&e.to_string(), 2));
            let part = probe_at(dev.as_ref(), offset)
                .unwrap_or_else(|| fail(&format!("No boot sector at offset {}", offset), 2));
            as_devices(&parent, &[part], false).remove(0)
        }
    };

    // A locked BitLocker volume: unlocked with --bitlocker, or by itself when
    // BitLocker is suspended.
    let device = if is_bitlocker_volume(&device) {
        match bitlocker_device(&device, bitlocker.as_deref().unwrap_or("")) {
            Ok(d) => {
                eprintln!("Unlocked BitLocker volume {}", device.display_name);
                d
            }
            Err(_) if bitlocker.is_none() => fail(
                "This volume is encrypted with BitLocker. Add --bitlocker <password or recovery key> to unlock it.",
                2,
            ),
            Err(e) => fail(&e.to_string(), 2),
        }
    } else {
        device
    };

    // Windows refuses raw reads of BitLocker volumes on some builds; a shadow
    // copy of the volume still reads.
    let device = if volume_read_blocked(&device) {
        if !snapshot {
            fail(
                "Windows won't read this drive raw (it is most likely encrypted with BitLocker). \
                 Add --snapshot to scan it through a temporary shadow copy (deleted afterwards).",
                2,
            );
        }
        eprintln!(
            "Taking a temporary shadow copy of {}...",
            device.display_name
        );
        shadow::snapshot_for_scan(&device).unwrap_or_else(|e| fail(&e.to_string(), 2))
    } else {
        device
    };

    // Checked before the scan: hours of work must not end in a refusal.
    if let Some(path) = &save_to {
        guard_write(&device, path, "save the scan");
    }
    if let Some(dest) = &out_dir {
        guard_write(&device, dest, "recover");
    }

    let resume_cfg = if mode == ScanMode::QuickTree || !resume::checkpointable(&device) {
        if resume_flag {
            eprintln!(
                "Note: --resume only applies to carve / combined scans of a drive, not to quick or --snapshot scans."
            );
        }
        None
    } else {
        checkpoint_config(&device, resume_dir.as_deref(), resume_flag)
    };
    if let Some(cfg) = &resume_cfg {
        resume::cleanup_old(&cfg.dir, resume::MAX_AGE);
        match resume::probe(&cfg.dir, &device, mode, &opts) {
            Some(info) if resume_flag => println!(
                "Resuming the interrupted scan of {} from {}% ({} files found so far).",
                info.device_name,
                resume::percent(info.fraction),
                info.found
            ),
            Some(info) => println!(
                "An interrupted scan of {} stopped at {}% ({} files found). Add --resume to continue it; this run starts over.",
                info.device_name,
                resume::percent(info.fraction),
                info.found
            ),
            None if resume_flag => {
                println!("No interrupted scan with these options to resume; starting over.")
            }
            None => {}
        }
    }

    if trims_deleted_data(&device) {
        eprintln!(
            "Note: this is an SSD with TRIM; deleted files are usually wiped within minutes, \
             so the scan may find little or nothing. A shadow copy of the drive is the best chance."
        );
    }
    println!("Scanning {} ({:?})...", device.display_name, mode);
    let cancel = Arc::new(AtomicBool::new(false));
    let res = run_scan_resumable(
        &device,
        mode,
        &opts,
        resume_cfg.as_ref(),
        &cancel,
        &mut |ev| {
            if let ScanEvent::Progress {
                stage,
                fraction,
                found_count,
                detail,
            } = ev
            {
                eprintln!(
                    "[{:>12}] {:>5.1}% | found={} | {}",
                    stage,
                    fraction * 100.0,
                    found_count,
                    detail
                );
            }
        },
    );

    let (entries, elapsed_secs, warnings) = match res {
        ScanEvent::Failed(err) => fail(&err, 2),
        ScanEvent::Finished {
            entries,
            elapsed_secs,
            warnings,
        } => (entries, elapsed_secs, warnings),
        ScanEvent::Progress { .. } => return,
    };
    for w in &warnings {
        eprintln!("Note: {}", w);
    }
    if let Some(path) = &save_to {
        match save_session(path, &device, elapsed_secs, &warnings, &entries) {
            Ok(()) => println!(
                "Scan saved: {} (open it in the GUI with \"Open Scan\")",
                path.display()
            ),
            // Without --out, saving was all there was to do.
            Err(e) if out_dir.is_none() => fail(&format!("Could not save the scan: {e}"), 2),
            Err(e) => eprintln!("Could not save the scan: {}", e),
        }
    }
    let matched: Vec<_> = entries
        .into_iter()
        .filter(|e| folder.as_ref().is_none_or(|f| e.is_in_folder(f)))
        .filter(|e| filter.as_ref().is_none_or(|f| e.path_contains(f)))
        .collect();
    let sizes = matched.iter().map(|e| e.size);
    let total_bytes = sizes.fold(0, u64::saturating_add);
    println!(
        "Done in {:.2}s: {} matched files ({})",
        elapsed_secs,
        matched.len(),
        format_bytes(total_bytes)
    );

    let Some(dest) = out_dir else {
        for e in matched.iter().take(30) {
            println!(
                "  [{}] {:>10} | {} | {}",
                e.health.label(false),
                format_bytes(e.size),
                e.source,
                e.rel_path
            );
        }
        if matched.len() > 30 {
            println!("  ... and {} more", matched.len() - 30);
        }
        shadow::delete_temp_snapshots();
        return;
    };

    let dev = open_device_reader(&device).unwrap_or_else(|e| fail(&e.to_string(), 2));
    let rec_opts = RecoverOptions {
        separate_trimmed: true,
        verify,
        // Photos get structural checks only: full decoders would double
        // the size of the CLI.
        image_decoder: None,
    };
    let sum = recover_entries_with(&dev, &matched, &dest, &rec_opts, &cancel, &mut |ev| {
        if let RecoverEvent::Progress {
            done_files,
            total_files,
            bytes_written,
            ..
        } = ev
        {
            eprintln!(
                "Recovering {}/{} ({})",
                done_files,
                total_files,
                format_bytes(bytes_written)
            );
        }
    });
    println!(
        "Recovered: intact={}, partial={}, overwritten={}, zero={}, trimmed_sep={}, err={}, bytes={}, dest={}",
        sum.recovered_intact,
        sum.recovered_partial,
        sum.recovered_overwritten,
        sum.recovered_zero_size,
        sum.separated_trimmed,
        sum.skipped_errors,
        format_bytes(sum.bytes_written),
        sum.dest_dir
    );
    if verify {
        println!(
            "Verified: ok={}, corrupt={} (details and SHA-256 in the report)",
            sum.verified_ok, sum.verified_bad
        );
    }
    if let Some(report) = &sum.report_path {
        println!("Report: {}", report);
    }
    shadow::delete_temp_snapshots();
}

/// Volumes and disks, plus shadow copies when `shadows` (listing them takes
/// a second or two, so only when asked for).
fn all_devices(shadows: bool) -> Vec<DeviceInfo> {
    let mut devs = enumerate_devices();
    if shadows {
        let found = shadow::list_shadow_copies();
        let extra = shadow::as_devices(&found, &devs);
        devs.extend(extra);
    }
    devs
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("list") => {
            for d in all_devices(true) {
                let id = match shadow::origin_root(&d) {
                    Some(_) => d.raw_device_path.clone(),
                    None => d.id.clone(),
                };
                println!(
                    "{:<18} | {:<18} | {:<7} | {}",
                    id,
                    d.bus_kind.label(false),
                    d.fs_kind,
                    d.display_name
                );
            }
        }
        Some("scan") if args.len() >= 3 => scan_cmd(&args),
        Some("find-partitions") if args.len() >= 3 => find_partitions_cmd(&args[2]),
        Some("backup-table") if args.len() >= 4 => {
            backup_table_cmd(&args[2], &args[3], args.iter().any(|a| a == "--search"))
        }
        Some("image") if args.len() >= 4 => image_cmd(&args),
        Some("help" | "--help" | "-h" | "/?") => print_usage(),
        other => {
            print_usage();
            match other {
                Some("scan" | "find-partitions" | "backup-table" | "image") => {
                    fail("something is missing after the command", 1)
                }
                Some(c) => fail(&format!("Unknown command: {c}"), 1),
                None => fail("no command given", 1),
            }
        }
    }
}
