//! Linux disk discovery: disks and partitions from `/sys/block`, mount points
//! and file systems from `/proc/self/mountinfo`, labels from
//! `/dev/disk/by-label`. The parsing works on plain text and directories, so
//! it is tested on every OS; only the paths it reads are Linux-specific.

use std::collections::HashMap;
use std::path::Path;

use crate::core::types::{format_bytes, BusKind, DeviceInfo, FileSystemKind};

/// One line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// `major:minor` of the mounted block device.
    pub dev: (u32, u32),
    pub mount_point: String,
    pub fs_type: String,
    /// What was mounted: `/dev/sda1`, `/dev/mapper/root`, `proc`, ...
    pub source: String,
}

/// mountinfo escapes space, tab, newline and backslash as `\040`-style octal.
fn unescape_octal(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            let oct = &b[i + 1..i + 4];
            if oct.iter().all(|c| (b'0'..=b'7').contains(c)) {
                let oct = std::str::from_utf8(oct).unwrap_or("0");
                if let Ok(v) = u8::from_str_radix(oct, 8) {
                    out.push(v);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `/proc/self/mountinfo`:
/// `36 35 8:1 / /home rw,relatime shared:1 - ext4 /dev/sda1 rw`.
pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let f: Vec<&str> = left.split(' ').collect();
            let (maj, min) = f.get(2)?.split_once(':')?;
            Some(Mount {
                dev: (maj.parse().ok()?, min.parse().ok()?),
                mount_point: unescape_octal(f.get(4)?),
                fs_type: right.split(' ').next()?.to_string(),
                source: unescape_octal(right.split(' ').nth(1).unwrap_or("")),
            })
        })
        .collect()
}

/// File system kind from a mount's type (`ntfs3`, `vfat`, ...). `fuseblk`
/// (ntfs-3g) and unmounted partitions stay unknown; the scan reads the boot
/// sector itself.
pub fn fs_kind_of(fs_type: &str) -> FileSystemKind {
    match fs_type {
        "ntfs" | "ntfs3" => FileSystemKind::Ntfs,
        "exfat" => FileSystemKind::ExFat,
        "vfat" | "msdos" => FileSystemKind::Fat32,
        "ext2" | "ext3" | "ext4" => FileSystemKind::Ext4,
        "hfsplus" => FileSystemKind::HfsPlus,
        "apfs" => FileSystemKind::Apfs,
        _ => FileSystemKind::Unknown,
    }
}

/// `major:minor` from a sysfs `dev` file.
fn read_dev(dir: &Path) -> Option<(u32, u32)> {
    let s = std::fs::read_to_string(dir.join("dev")).ok()?;
    let (a, b) = s.trim().split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn read_u64(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Number identifying a whole disk, for "is the destination on the disk being
/// scanned": its `major:minor` packed into a `u32`.
pub fn disk_number(dev: (u32, u32)) -> u32 {
    (dev.0 << 20) | (dev.1 & 0xF_FFFF)
}

/// Labels by device name (`sda1` -> `Photos`) from a `/dev/disk/by-label`
/// style directory of symlinks.
pub fn read_labels(by_label: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(by_label) else {
        return out;
    };
    for e in rd.flatten() {
        let Ok(target) = std::fs::read_link(e.path()) else {
            continue;
        };
        if let Some(dev) = target.file_name() {
            // udev escapes characters in labels the same way as mountinfo,
            // but as `\x20` hex.
            let label = e.file_name().to_string_lossy().replace("\\x20", " ");
            out.insert(dev.to_string_lossy().into_owned(), label);
        }
    }
    out
}

/// Disks and partitions under a `/sys/block` style directory. Disks are raw
/// sources (`is_physical_partition`), partitions are volumes with their mount
/// point, file system and label when known.
/// Disks under `sys_block` with their partitions. `probe` tells the file
/// system on an unmounted device from its path (`Unknown` when it can't be
/// read, as without root). A disk with a file system and no partition table,
/// like a USB stick formatted as a whole, is listed as a volume too.
pub fn list_devices(
    sys_block: &Path,
    mounts: &[Mount],
    labels: &HashMap<String, String>,
    probe: &dyn Fn(&str) -> FileSystemKind,
) -> Vec<DeviceInfo> {
    let mut disks: Vec<_> = match std::fs::read_dir(sys_block) {
        Ok(rd) => rd.flatten().collect(),
        Err(_) => return Vec::new(),
    };
    disks.sort_by_key(|e| e.file_name());
    let mount_of = |dev: (u32, u32)| {
        mounts
            .iter()
            .filter(|m| m.dev == dev)
            .min_by_key(|m| m.mount_point.len())
    };

    let mut out = Vec::new();
    for disk in disks {
        let name = disk.file_name().to_string_lossy().into_owned();
        if ["loop", "ram", "zram", "sr", "fd"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            continue;
        }
        let dir = disk.path();
        let total = read_u64(&dir.join("size")).unwrap_or(0) * 512;
        let Some(dev) = read_dev(&dir) else { continue };
        if total == 0 {
            continue;
        }
        let removable = read_u64(&dir.join("removable")) == Some(1);
        let sector_size = read_u64(&dir.join("queue/logical_block_size"))
            .filter(|&s| (512..=4096).contains(&s))
            .unwrap_or(512) as u32;
        let bus_kind = if name.starts_with("nvme") {
            BusKind::Nvme
        } else if name.starts_with("mmcblk") {
            BusKind::SdMmc
        } else if ["vd", "xvd", "dm-", "md"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            // Virtual machine disks, device-mapper (LVM, LUKS) and software RAID.
            BusKind::Virtual
        } else if removable {
            BusKind::Usb
        } else {
            BusKind::Sata
        };
        let disk_no = disk_number(dev);
        let base = DeviceInfo {
            id: format!("/dev/{}", name),
            display_name: format!("/dev/{} ({})", name, format_bytes(total)),
            mount_point: None,
            volume_label: name.clone(),
            fs_kind: FileSystemKind::Unknown,
            bus_kind,
            is_removable: removable,
            is_physical_partition: true,
            total_bytes: total,
            free_bytes: 0,
            sector_size,
            base_offset: 0,
            part_length: total,
            raw_device_path: format!("/dev/{}", name),
            physical_disk_number: Some(disk_no),
        };

        let mut parts: Vec<_> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().join("partition").exists())
                    .collect()
            })
            .unwrap_or_default();
        parts.sort_by_key(|e| read_u64(&e.path().join("partition")).unwrap_or(0));
        for p in parts {
            let pname = p.file_name().to_string_lossy().into_owned();
            let pdir = p.path();
            let size = read_u64(&pdir.join("size")).unwrap_or(0) * 512;
            let Some(pdev) = read_dev(&pdir) else {
                continue;
            };
            if size == 0 {
                continue;
            }
            let mount = mount_of(pdev);
            let fs_kind = mount.map_or_else(
                || probe(&format!("/dev/{pname}")),
                |m| fs_kind_of(&m.fs_type),
            );
            let label = labels.get(&pname).cloned().unwrap_or_default();
            let mut title = format!("/dev/{}", pname);
            if !label.is_empty() {
                title = format!("{} [{}]", title, label);
            }
            if let Some(m) = mount {
                title = format!("{} on {}", title, m.mount_point);
            }
            out.push(DeviceInfo {
                id: format!("/dev/{}", pname),
                display_name: format!("{} - {} ({})", title, fs_kind, format_bytes(size)),
                mount_point: mount.map(|m| m.mount_point.clone()),
                volume_label: label,
                fs_kind,
                is_physical_partition: false,
                total_bytes: size,
                part_length: size,
                raw_device_path: format!("/dev/{}", pname),
                ..base.clone()
            });
        }
        if !out.iter().any(|d| d.physical_disk_number == Some(disk_no)) {
            let mount = mount_of(dev);
            let fs_kind =
                mount.map_or_else(|| probe(&base.raw_device_path), |m| fs_kind_of(&m.fs_type));
            if mount.is_some() || fs_kind != FileSystemKind::Unknown {
                let label = labels.get(&name).cloned().unwrap_or_default();
                let mut title = format!("/dev/{}", name);
                if !label.is_empty() {
                    title = format!("{} [{}]", title, label);
                }
                if let Some(m) = mount {
                    title = format!("{} on {}", title, m.mount_point);
                }
                out.push(DeviceInfo {
                    id: format!("/dev/{}:volume", name),
                    display_name: format!("{} - {} ({})", title, fs_kind, format_bytes(total)),
                    mount_point: mount.map(|m| m.mount_point.clone()),
                    volume_label: label,
                    fs_kind,
                    is_physical_partition: false,
                    ..base.clone()
                });
            }
        }
        out.push(base);
    }
    out
}

/// `major:minor` of the device that holds `path`, from its `st_dev`, using
/// the Linux encoding of device numbers.
pub fn dev_of_st_dev(st_dev: u64) -> (u32, u32) {
    let major = ((st_dev >> 8) & 0xfff) | ((st_dev >> 32) & !0xfff);
    let minor = (st_dev & 0xff) | ((st_dev >> 12) & !0xff);
    (major as u32, minor as u32)
}

/// The whole disk a block device belongs to, from a `/sys/dev/block` style
/// directory: a partition's entry is a symlink into its disk's folder.
pub fn disk_of(sys_dev_block: &Path, dev: (u32, u32)) -> Option<(u32, u32)> {
    let entry = sys_dev_block.join(format!("{}:{}", dev.0, dev.1));
    let real = std::fs::canonicalize(&entry).ok()?;
    if real.join("partition").exists() {
        read_dev(real.parent()?)
    } else {
        Some(dev)
    }
}

/// The mount that holds `path` (the one with the longest matching mount point,
/// and of equal ones the last mounted).
pub fn mount_for<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    mounts
        .iter()
        .filter(|m| path.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.len())
}

/// One block device in a stack: the disk it is on (itself, when it is a whole
/// disk) and the devices a mapped one is made of.
pub struct Node {
    pub whole: (u32, u32),
    pub parts: Vec<(u32, u32)>,
}

/// Every disk holding bytes of block device `dev`, following LUKS, LVM and md
/// RAID down to the hardware. Empty when a link of the chain cannot be read:
/// half an answer must not read as "another disk".
pub fn disks_under(dev: (u32, u32), lookup: &dyn Fn((u32, u32)) -> Option<Node>) -> Vec<u32> {
    let mut disks = Vec::new();
    let mut todo = vec![dev];
    let mut seen = Vec::new();
    while let Some(d) = todo.pop() {
        if seen.contains(&d) {
            continue;
        }
        seen.push(d);
        let Some(node) = lookup(d) else {
            return Vec::new();
        };
        let number = disk_number(node.whole);
        if !disks.contains(&number) {
            disks.push(number);
        }
        // A partition of a mapped device: that device has the `slaves`.
        if node.whole != d {
            todo.push(node.whole);
        }
        todo.extend(node.parts);
    }
    disks
}

/// [`Node`] of `dev` from a `/sys/dev/block` style directory.
pub fn sysfs_node(sys_dev_block: &Path, dev: (u32, u32)) -> Option<Node> {
    let whole = disk_of(sys_dev_block, dev)?;
    let slaves = sys_dev_block.join(format!("{}:{}/slaves", dev.0, dev.1));
    let parts = match std::fs::read_dir(slaves) {
        Ok(rd) => rd
            .map(|e| read_dev(&e.ok()?.path()))
            .collect::<Option<Vec<_>>>()?,
        // Partitions have no `slaves` folder.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    Some(Node { whole, parts })
}

/// The devices of the btrfs file system that `member` (a device name such as
/// `sda2`) belongs to, from `/sys/fs/btrfs`. btrfs can span several disks but
/// mounts name only one of them.
pub fn btrfs_members(sys_fs_btrfs: &Path, member: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(sys_fs_btrfs) else {
        return Vec::new();
    };
    for fs in rd.flatten() {
        let devices = fs.path().join("devices");
        if devices.join(member).exists() {
            if let Ok(list) = std::fs::read_dir(devices) {
                let mut names: Vec<String> = list
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                return names;
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
23 22 259:1 / /boot/efi rw,relatime shared:2 - vfat /dev/nvme0n1p1 rw
40 22 8:17 / /media/me/My\\040Photos rw,nosuid shared:30 - exfat /dev/sdb1 rw
41 22 8:18 / /mnt/win rw shared:31 - fuseblk /dev/sdb2 rw
42 22 0:45 / /proc rw - proc proc rw
garbage line
";

    #[test]
    fn mountinfo_is_parsed_and_unescaped() {
        let m = parse_mountinfo(MOUNTINFO);
        assert_eq!(m.len(), 5);
        assert_eq!(m[0].dev, (259, 2));
        assert_eq!(m[0].mount_point, "/");
        assert_eq!(m[2].mount_point, "/media/me/My Photos");
        assert_eq!(fs_kind_of(&m[2].fs_type), FileSystemKind::ExFat);
        assert_eq!(fs_kind_of(&m[1].fs_type), FileSystemKind::Fat32);
        assert_eq!(fs_kind_of(&m[0].fs_type), FileSystemKind::Ext4);
        assert_eq!(fs_kind_of("ext3"), FileSystemKind::Ext4);
        assert_eq!(fs_kind_of("ext2"), FileSystemKind::Ext4);
        assert_eq!(fs_kind_of(&m[3].fs_type), FileSystemKind::Unknown);
    }

    #[test]
    fn encrypted_and_lvm_volumes_lead_to_their_disks() {
        // nvme0n1 (259:0) > p3 (259:3) > LUKS dm-0 (253:0) > LVM dm-1 (253:1);
        // dm-2 also spans sdb (8:16).
        let lookup = |d: (u32, u32)| {
            let node = |whole, parts: &[(u32, u32)]| {
                Some(Node {
                    whole,
                    parts: parts.to_vec(),
                })
            };
            match d {
                (259, 0) => node((259, 0), &[]),
                (259, 3) => node((259, 0), &[]),
                (253, 0) => node((253, 0), &[(259, 3)]),
                (253, 1) => node((253, 1), &[(253, 0)]),
                (253, 2) => node((253, 2), &[(253, 0), (8, 16)]),
                (8, 16) => node((8, 16), &[]),
                _ => None,
            }
        };
        let nvme = disk_number((259, 0));
        assert!(disks_under((253, 1), &lookup).contains(&nvme));
        let spanned = disks_under((253, 2), &lookup);
        assert!(spanned.contains(&nvme) && spanned.contains(&disk_number((8, 16))));
        assert!(!disks_under((8, 16), &lookup).contains(&nvme));
        // A broken chain says nothing rather than half.
        assert!(disks_under((253, 9), &lookup).is_empty());
    }

    #[test]
    fn the_mount_holding_a_path_is_the_deepest_one() {
        let m = parse_mountinfo(MOUNTINFO);
        let source = |p: &str| mount_for(&m, Path::new(p)).map(|m| m.source.as_str());
        assert_eq!(source("/boot/efi/x"), Some("/dev/nvme0n1p1"));
        assert_eq!(source("/home/me"), Some("/dev/nvme0n1p2"));
        assert_eq!(source("/media/me/My Photos/a"), Some("/dev/sdb1"));
    }

    #[test]
    fn st_dev_decoding_matches_glibc() {
        // makedev(8, 17) and makedev(259, 2) as glibc encodes them.
        assert_eq!(dev_of_st_dev(0x811), (8, 17));
        assert_eq!(dev_of_st_dev(0x10302), (259, 2));
        // Large minor numbers use the high bits.
        let st = (0x12u64 << 8) | 0x34 | (0x5u64 << 20);
        assert_eq!(dev_of_st_dev(st), (0x12, 0x534));
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn disks_and_partitions_are_listed_from_sysfs() {
        let root =
            std::env::temp_dir().join(format!("openrecover_sysblock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sb = root.join("block");
        // A USB stick with two partitions, a loop device to skip.
        write(&sb.join("sdb/size"), "1000000\n");
        write(&sb.join("sdb/dev"), "8:16\n");
        write(&sb.join("sdb/removable"), "1\n");
        write(&sb.join("sdb/queue/logical_block_size"), "512\n");
        write(&sb.join("sdb/sdb2/partition"), "2\n");
        write(&sb.join("sdb/sdb2/size"), "600000\n");
        write(&sb.join("sdb/sdb2/dev"), "8:18\n");
        write(&sb.join("sdb/sdb1/partition"), "1\n");
        write(&sb.join("sdb/sdb1/size"), "200000\n");
        write(&sb.join("sdb/sdb1/dev"), "8:17\n");
        write(&sb.join("loop0/size"), "1000\n");
        write(&sb.join("loop0/dev"), "7:0\n");
        // A card formatted as a whole, with no partition table, and an empty disk.
        write(&sb.join("sdc/size"), "4000\n");
        write(&sb.join("sdc/dev"), "8:32\n");
        write(&sb.join("sdc/removable"), "1\n");
        write(&sb.join("sdd/size"), "4000\n");
        write(&sb.join("sdd/dev"), "8:48\n");

        let mounts = parse_mountinfo(MOUNTINFO);
        let labels = HashMap::from([("sdb1".to_string(), "My Photos".to_string())]);
        let probe = |path: &str| {
            if path == "/dev/sdc" {
                FileSystemKind::Fat32
            } else {
                FileSystemKind::Unknown
            }
        };
        let devs = list_devices(&sb, &mounts, &labels, &probe);
        let _ = std::fs::remove_dir_all(&root);

        let ids: Vec<_> = devs.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "/dev/sdb1",
                "/dev/sdb2",
                "/dev/sdb",
                "/dev/sdc:volume",
                "/dev/sdc",
                "/dev/sdd"
            ]
        );
        let card = &devs[3];
        assert_eq!(card.fs_kind, FileSystemKind::Fat32);
        assert!(!card.is_physical_partition);
        assert_eq!(card.raw_device_path, "/dev/sdc");
        assert_eq!(card.total_bytes, 4000 * 512);
        let p1 = &devs[0];
        assert_eq!(p1.mount_point.as_deref(), Some("/media/me/My Photos"));
        assert_eq!(p1.fs_kind, FileSystemKind::ExFat);
        assert_eq!(p1.volume_label, "My Photos");
        assert_eq!(p1.total_bytes, 200_000 * 512);
        assert!(p1.is_removable && !p1.is_physical_partition);
        assert_eq!(p1.bus_kind, BusKind::Usb);
        assert_eq!(p1.physical_disk_number, Some(disk_number((8, 16))));
        assert_eq!(devs[1].mount_point.as_deref(), Some("/mnt/win"));
        assert!(devs[2].is_physical_partition);
        assert_eq!(devs[2].total_bytes, 1_000_000 * 512);
    }
}
