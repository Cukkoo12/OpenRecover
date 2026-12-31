//! Volume Shadow Copies ("Previous Versions" / restore points): snapshots
//! Windows takes of a volume. A file deleted, or overwritten, after the
//! snapshot is still whole inside it, even on an SSD where TRIM has already
//! zeroed the original clusters. A snapshot opens like any NTFS volume, so the
//! normal scanner reads it; the results are cut down to what differs from the
//! live volume today.

use std::collections::HashMap;
use std::path::Path;

use crate::core::types::{DeviceInfo, FileHealth, RecoveredEntry};

/// One shadow copy of a volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowCopy {
    /// `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN`
    pub device_path: String,
    /// Drive letter of the original volume, e.g. `C:`; empty when it has none.
    pub volume: String,
    /// Local creation time, `YYYY-MM-DD HH:MM`.
    pub created: String,
}

const ID_PREFIX: &str = "vss:";

/// Parses `device|C:|2026-12-01 10:00` lines (the listing command's output).
pub fn parse_listing(text: &str) -> Vec<ShadowCopy> {
    let mut out: Vec<ShadowCopy> = text
        .lines()
        .filter_map(|l| {
            let mut p = l.trim().splitn(3, '|');
            let device_path = p.next()?.trim().to_string();
            if !device_path.contains("HarddiskVolumeShadowCopy") {
                return None;
            }
            Some(ShadowCopy {
                device_path,
                volume: p.next().unwrap_or("").trim().to_ascii_uppercase(),
                created: p.next().unwrap_or("").trim().to_string(),
            })
        })
        .collect();
    // Newest first: the snapshot closest to the loss is usually the one wanted.
    out.sort_by(|a, b| b.created.cmp(&a.created));
    out
}

/// PowerShell by its full path: a file of that name next to the program would
/// be found first, and run with its administrator rights.
#[cfg(windows)]
fn powershell() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let root = std::env::var_os("SystemRoot").filter(|v| Path::new(v).is_absolute());
    let exe = std::path::PathBuf::from(root.unwrap_or_else(|| r"C:\Windows".into()))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut c = std::process::Command::new(exe);
    c.args(["-NoProfile", "-NonInteractive", "-Command"])
        .creation_flags(CREATE_NO_WINDOW);
    c
}

/// Lists the shadow copies on this PC (needs administrator rights). WMI's
/// property names are not translated, unlike `vssadmin`'s output.
#[cfg(windows)]
pub fn list_shadow_copies() -> Vec<ShadowCopy> {
    let script = "$ErrorActionPreference='SilentlyContinue'; $v=@{}; \
        Get-CimInstance Win32_Volume | % { $v[$_.DeviceID]=$_.DriveLetter }; \
        Get-CimInstance Win32_ShadowCopy | % { '{0}|{1}|{2}' -f $_.DeviceObject, \
        $v[$_.VolumeName], $_.InstallDate.ToString('yyyy-MM-dd HH:mm') }";
    let out = powershell().arg(script).output();
    match out {
        Ok(o) => parse_listing(&String::from_utf8_lossy(&o.stdout)),
        Err(_) => Vec::new(),
    }
}

#[cfg(not(windows))]
pub fn list_shadow_copies() -> Vec<ShadowCopy> {
    Vec::new()
}

// ----------------- temporary snapshots for blocked volumes -----------------

/// Snapshots this process made to read a volume Windows wouldn't read
/// directly; deleted by [`delete_temp_snapshots`] when the program ends.
static TEMP_SNAPSHOTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(windows)]
fn run_powershell(script: &str) -> std::io::Result<String> {
    let out = powershell().arg(script).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Plain words for a `Win32_ShadowCopy.Create` return code.
#[cfg(windows)]
fn vss_error(code: &str) -> String {
    let why = match code.trim() {
        "1" => "access denied (run as administrator)",
        "3" | "4" => "this volume doesn't support shadow copies",
        "6" => "not enough space reserved for shadow copies",
        "8" => "too many shadow copies already exist",
        "9" | "7" => "another shadow copy operation is running, try again",
        "10" | "11" | "12" => "the Volume Shadow Copy service failed or is turned off",
        _ => "the Volume Shadow Copy service refused",
    };
    format!("{} (VSS code {})", why, code.trim())
}

/// Takes a shadow copy of the volume at `root` (`C:\`) and returns a scan
/// source for it that otherwise looks like the volume itself: the normal
/// scan (deleted files, deep scan) runs on it, and recovering onto the
/// volume stays blocked. The snapshot is remembered and deleted at exit.
#[cfg(windows)]
pub fn snapshot_for_scan(volume: &DeviceInfo) -> std::io::Result<DeviceInfo> {
    let root = volume
        .mount_point
        .clone()
        .ok_or_else(|| std::io::Error::other("not a mounted volume"))?;
    let letter = root.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    if !(root.len() == 3 && letter && root.ends_with(":\\")) {
        return Err(std::io::Error::other("not a drive letter"));
    }
    let script = format!(
        "$r = Invoke-CimMethod -ClassName Win32_ShadowCopy -MethodName Create \
         -Arguments @{{Volume='{root}'; Context='ClientAccessible'}}; \
         if ($r.ReturnValue -ne 0) {{ 'ERR|' + $r.ReturnValue }} else {{ \
         $s = Get-CimInstance Win32_ShadowCopy | Where-Object ID -eq $r.ShadowID; \
         'OK|' + $r.ShadowID + '|' + $s.DeviceObject }}"
    );
    let out = run_powershell(&script)?;
    let line = out
        .lines()
        .find(|l| l.starts_with("OK|") || l.starts_with("ERR|"));
    match line.map(|l| l.splitn(3, '|').collect::<Vec<_>>()) {
        Some(p) if p[0] == "OK" && p.len() == 3 => {
            let (id, path) = (p[1].trim().to_string(), p[2].trim().to_string());
            // Remembered first: it is there even if it can't be used.
            TEMP_SNAPSHOTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(id);
            if !path.contains("ShadowCopy") {
                delete_temp_snapshots();
                return Err(std::io::Error::other("the new shadow copy was not found"));
            }
            delete_on_ctrl_c();
            let mut dev = volume.clone();
            dev.id = format!("snapshot:{}", root);
            dev.raw_device_path = path;
            dev.base_offset = 0;
            dev.part_length = 0;
            Ok(dev)
        }
        Some(p) if p[0] == "ERR" && p.len() > 1 => Err(std::io::Error::other(vss_error(p[1]))),
        _ => Err(std::io::Error::other(
            "the Volume Shadow Copy service didn't answer (is it turned off?)",
        )),
    }
}

/// Ctrl+C or closing the console ends the program without the usual way out;
/// the snapshots go first then too.
#[cfg(windows)]
fn delete_on_ctrl_c() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    unsafe extern "system" fn handler(_: u32) -> windows_sys::core::BOOL {
        delete_temp_snapshots();
        0 // and then what usually happens
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        SetConsoleCtrlHandler(Some(handler), 1);
    });
}

#[cfg(not(windows))]
pub fn snapshot_for_scan(_volume: &DeviceInfo) -> std::io::Result<DeviceInfo> {
    Err(std::io::Error::other("shadow copies exist only on Windows"))
}

/// Deletes the snapshots [`snapshot_for_scan`] made. Only those: their IDs
/// were recorded when they were created.
pub fn delete_temp_snapshots() {
    let ids = std::mem::take(&mut *TEMP_SNAPSHOTS.lock().unwrap_or_else(|e| e.into_inner()));
    #[cfg(windows)]
    for id in ids {
        // Only a GUID ever gets here, but never pass anything else to the shell.
        let is_guid = id.len() == 38
            && id.starts_with('{')
            && id.ends_with('}')
            && id[1..37].chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        if is_guid {
            let _ = run_powershell(&format!(
                "Get-CimInstance Win32_ShadowCopy | Where-Object ID -eq '{id}' | Remove-CimInstance"
            ));
        }
    }
    #[cfg(not(windows))]
    drop(ids);
}

/// Scan sources for the shadow copies, taking file system and disk details
/// from the live volume each one belongs to.
pub fn as_devices(shadows: &[ShadowCopy], volumes: &[DeviceInfo]) -> Vec<DeviceInfo> {
    shadows
        .iter()
        .filter_map(|s| {
            let root = format!("{}\\", s.volume);
            let orig = volumes
                .iter()
                .find(|d| d.mount_point.as_deref() == Some(root.as_str()))?;
            Some(DeviceInfo {
                id: format!("{}{}|{}", ID_PREFIX, root, s.device_path),
                display_name: format!("{}  {}", s.volume, s.created),
                mount_point: None,
                volume_label: s.created.clone(),
                fs_kind: orig.fs_kind,
                bus_kind: orig.bus_kind,
                is_removable: false,
                is_physical_partition: false,
                total_bytes: orig.total_bytes,
                free_bytes: 0,
                sector_size: orig.sector_size,
                base_offset: 0,
                part_length: 0,
                raw_device_path: s.device_path.clone(),
                physical_disk_number: orig.physical_disk_number,
            })
        })
        .collect()
}

/// For a shadow copy source: the live volume's root (`C:\`) it was taken of.
pub fn origin_root(device: &DeviceInfo) -> Option<&str> {
    let rest = device.id.strip_prefix(ID_PREFIX)?;
    rest.split('|').next().filter(|r| !r.is_empty())
}

/// Windows and program folders change with every update; their old versions
/// would bury the user's own files.
pub(crate) fn is_system_path(rel: &str) -> bool {
    let first = rel.split('/').next().unwrap_or("");
    [
        "Windows",
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
        "System Volume Information",
        "$Extend",
        // Folder unknown, so it can't be compared with the live drive.
        "_Orphaned",
        "XboxGames",
        "$Recycle.Bin",
        "$WinREAgent",
        "Recovery",
        "pagefile.sys",
        "hiberfil.sys",
        "swapfile.sys",
        "DumpStack.log.tmp",
    ]
    .iter()
    .any(|s| first.eq_ignore_ascii_case(s))
}

/// Files programs rewrite all the time and nobody comes looking for: browser
/// and app caches, temp folders, database logs / locks, empty files, and the
/// app data under `AppData` / dot-folders (`.gradle`, `.vscode`). On a real
/// system drive they are about 99% of what changed since a snapshot; people
/// look there for their documents, photos and projects.
pub(crate) fn is_churn(e: &RecoveredEntry) -> bool {
    e.size == 0 || is_churn_path(&e.rel_path)
}

/// Cache / temp / log churn judged by the path alone.
fn is_churn_path(rel_path: &str) -> bool {
    let (folder, name) = split_path(rel_path);
    let name = name.to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "log" | "log.old" | "lock" | "lockfile" | "desktop.ini"
    ) || name.ends_with(".log")
        || name.ends_with(".tmp")
        || name.ends_with(".etl")
        || name.ends_with("-journal")
        || name.ends_with("-wal")
        || name.ends_with(".log1")
        || name.ends_with(".log2")
    {
        return true;
    }
    folder.split('/').any(|seg| {
        let s = seg.to_ascii_lowercase();
        s.contains("cache")
            || s.starts_with('.')
            || s == "appdata"
            || matches!(
                s.as_str(),
                "temp" | "tmp" | "logs" | "crashpad" | "crashdumps" | "inetcookies"
            )
    })
}

/// Name-only leftovers (folder index slack) that are not worth listing:
/// system folders and cache / temp / log churn, by the same rules as the
/// shadow copy comparison. The size is not used: NTFS often leaves the size
/// in a folder index entry at 0, so it says nothing about the lost file.
pub(crate) fn is_name_only_noise(e: &RecoveredEntry) -> bool {
    is_system_path(&e.rel_path) || is_churn_path(&e.rel_path)
}

fn split_path(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

/// Keeps the snapshot's files that are gone from the live volume, or whose
/// live copy is now different (another size or modified time): the versions
/// the user can't get any other way. System folders and cache / log churn are
/// dropped, and so are files already deleted when the snapshot was taken: a
/// snapshot only preserves what was live then, so their clusters were free and
/// are by now mostly zeroed or reused (measured on a real C: drive: 106k of
/// 121k), and a scan of the drive itself lists them anyway. Returns how many
/// entries were dropped.
pub fn keep_changed_since(entries: &mut Vec<RecoveredEntry>, live_root: &Path) -> usize {
    let before = entries.len();
    entries.retain(|e| {
        e.health == FileHealth::Existing && !is_system_path(&e.rel_path) && !is_churn(e)
    });

    // One directory listing per folder instead of one metadata call per file,
    // spread over several threads: a system drive has millions of files but
    // far fewer folders, and on Windows a listing carries each file's size and time.
    let mut folders: HashMap<String, &str> = HashMap::new();
    for e in entries.iter().filter(|e| e.health == FileHealth::Existing) {
        let folder = split_path(&e.rel_path).0;
        folders.entry(folder.to_lowercase()).or_insert(folder);
    }
    let folders: Vec<(String, &str)> = folders.into_iter().collect();
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 16);
    let chunk = folders.len().div_ceil(threads).max(1);
    let live: HashMap<String, Option<DirFiles>> = std::thread::scope(|s| {
        let handles: Vec<_> = folders
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    crate::core::background_priority();
                    part.iter()
                        .map(|(key, folder)| (key.clone(), list_live(live_root, folder)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    entries.retain(|e| {
        if e.health != FileHealth::Existing {
            return true;
        }
        let (folder, name) = split_path(&e.rel_path);
        let Some(Some(files)) = live.get(&folder.to_lowercase()) else {
            return true; // the whole folder is gone
        };
        match files.get(&name.to_lowercase()) {
            None => true, // deleted since the snapshot
            Some(&(len, mtime)) => len != e.size || (e.modified_unix - mtime).abs() > 2,
        }
    });
    before - entries.len()
}

/// A live folder's files by lower-case name: (size, modified Unix time).
type DirFiles = HashMap<String, (u64, i64)>;

/// [`list_dir`] of `folder` below `root`; never of a place outside it, which a
/// name in a damaged file system could lead to.
fn list_live(root: &Path, folder: &str) -> Option<DirFiles> {
    use std::path::Component::Normal;
    let inside = Path::new(folder)
        .components()
        .all(|c| matches!(c, Normal(_)));
    let dir = root.join(folder);
    inside
        .then(|| list_dir(&crate::core::recover::to_long_path(&dir)))
        .flatten()
}

/// Files of a live folder by lower-case name: (size, modified Unix time).
fn list_dir(dir: &Path) -> Option<DirFiles> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut out = HashMap::new();
    for de in rd.flatten() {
        let Ok(m) = de.metadata() else { continue };
        if !m.is_file() {
            continue;
        }
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        out.insert(
            de.file_name().to_string_lossy().to_lowercase(),
            (m.len(), mtime),
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{BusKind, FileCategory, FilePayload, FileSystemKind};

    #[test]
    fn listing_is_parsed_newest_first() {
        let text =
            "\r\n\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1|C:|2026-11-01 09:00\r\n\
                    garbage line\r\n\
                    \\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy4|d:|2026-12-01 10:30\r\n";
        let s = parse_listing(text);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].volume, "D:");
        assert!(s[0].device_path.ends_with("ShadowCopy4"));
        assert_eq!(s[1].created, "2026-11-01 09:00");
    }

    fn volume(letter: &str) -> DeviceInfo {
        DeviceInfo {
            id: format!("vol:{}", letter),
            display_name: String::new(),
            mount_point: Some(format!("{}\\", letter)),
            volume_label: String::new(),
            fs_kind: FileSystemKind::Ntfs,
            bus_kind: BusKind::Nvme,
            is_removable: false,
            is_physical_partition: false,
            total_bytes: 1 << 30,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: 1 << 30,
            raw_device_path: format!("\\\\.\\{}", letter),
            physical_disk_number: Some(0),
        }
    }

    #[test]
    fn shadow_devices_point_back_to_their_volume() {
        let shadows = parse_listing(
            "\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy2|C:|2026-12-01 10:00\n\
             \\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy3||2026-12-01 10:00\n",
        );
        let devs = as_devices(&shadows, &[volume("C:")]);
        assert_eq!(
            devs.len(),
            1,
            "a snapshot of a volume without a letter is skipped"
        );
        assert_eq!(origin_root(&devs[0]), Some("C:\\"));
        assert_eq!(devs[0].fs_kind, FileSystemKind::Ntfs);
        assert!(devs[0].raw_device_path.ends_with("ShadowCopy2"));
        assert_eq!(origin_root(&volume("C:")), None);
    }

    fn file(rel: &str, size: u64, mtime: i64, health: FileHealth) -> RecoveredEntry {
        RecoveredEntry {
            id: 1,
            rel_path: rel.into(),
            ext: String::new(),
            size,
            modified_unix: mtime,
            fs_kind: FileSystemKind::Ntfs,
            health,
            category: FileCategory::Other,
            source: Default::default(),
            payload: FilePayload::Empty,
        }
    }

    #[test]
    fn places_outside_the_live_drive_are_not_looked_at() {
        let root = std::env::temp_dir();
        assert!(list_live(&root, "").is_some());
        for folder in ["..", "a/../..", "/", "C:/", r"\\?\C:"] {
            if cfg!(windows) || !folder.contains(':') {
                assert!(list_live(&root, folder).is_none(), "{folder}");
            }
        }
    }

    #[test]
    fn only_files_changed_or_gone_since_the_snapshot_are_kept() {
        let root = std::env::temp_dir().join(format!("openrecover_vss_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Users/me")).unwrap();
        std::fs::write(root.join("Users/me/same.txt"), b"12345").unwrap();
        std::fs::write(root.join("Users/me/edited.txt"), b"longer now").unwrap();
        let mtime = std::fs::metadata(root.join("Users/me/same.txt"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let mut entries =
            vec![
            file("Users/me/same.txt", 5, mtime, FileHealth::Existing),
            file("Users/me/edited.txt", 5, mtime, FileHealth::Existing),
            file("Users/me/gone.jpg", 9, mtime, FileHealth::Existing),
            file("Windows/System32/x.dll", 9, mtime, FileHealth::Existing),
            file("Users/me/deleted-before.doc", 9, 0, FileHealth::Intact),
            // churn: caches, logs, empty files
            file(
                "Users/me/AppData/Local/Google/Chrome/User Data/Default/Cache/Cache_Data/f_0001",
                9,
                mtime,
                FileHealth::Existing,
            ),
            file("Users/me/AppData/Local/App/LOG.old", 9, mtime, FileHealth::Existing),
            file("Users/me/AppData/Local/Temp/x.dat", 9, mtime, FileHealth::Existing),
            file("Users/me/AppData/Roaming/App/settings.json", 9, mtime, FileHealth::Existing),
            file("Users/me/.gradle/caches.bin", 9, mtime, FileHealth::Existing),
            file("Users/me/empty.txt", 0, 0, FileHealth::ZeroByte),
        ];
        assert_eq!(keep_changed_since(&mut entries, &root), 9);
        let kept: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(kept, ["Users/me/edited.txt", "Users/me/gone.jpg"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
