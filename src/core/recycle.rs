//! Gives emptied Recycle Bin files their original names back.
//!
//! When the Recycle Bin is emptied, its files show up in a scan as
//! `$Recycle.Bin/<SID>/$RAB12CD.jpg`. Next to every `$R…` data file Windows
//! keeps a small `$I…` file holding the original full path, so the pair can be
//! matched and the `$R` file (or folder) renamed back to where it came from.

use std::collections::HashMap;

use crate::core::device::BlockDevice;
use crate::core::recover::read_entry_bytes;
use crate::core::types::{FileCategory, RecoveredEntry};

/// Folder that restored Recycle Bin items are listed under.
pub const RESTORED_ROOT: &str = "_RecycleBin";

/// Original path stored in a `$I` file (Vista/7 = version 1, Windows 10+ = version 2).
pub fn parse_index_file(data: &[u8]) -> Option<String> {
    if data.len() < 24 {
        return None;
    }
    let version = u64::from_le_bytes(data[0..8].try_into().ok()?);
    let utf16 = match version {
        1 => data.get(24..24 + 520)?,
        2 => {
            let chars = u32::from_le_bytes(data.get(24..28)?.try_into().ok()?) as usize;
            data.get(28..28 + chars.min(32_768) * 2)?
        }
        _ => return None,
    };
    let units: Vec<u16> = utf16
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&c| c != 0)
        .collect();
    let path = String::from_utf16(&units).ok()?;
    (!path.is_empty()).then_some(path)
}

/// `C:\Users\me\photo.jpg` -> `_RecycleBin/C/Users/me/photo.jpg`.
fn restored_path(original: &str) -> String {
    let cleaned = original.replace(':', "").replace('\\', "/");
    format!("{}/{}", RESTORED_ROOT, cleaned.trim_start_matches('/'))
}

/// Splits `…/$Recycle.Bin/<SID>/$RXXXXXX.ext[/rest]` into the item's letter
/// (`r` for data, `i` for the note about it), `…/$recycle.bin/<sid>`,
/// `xxxxxx.ext` and `rest`. Ignores the case of all but `rest`.
fn split_recycle_path(rel_path: &str) -> Option<(char, (String, String), String)> {
    let parts: Vec<&str> = rel_path.split('/').collect();
    let bin = parts
        .iter()
        .position(|p| p.eq_ignore_ascii_case("$recycle.bin"))?;
    let item = parts.get(bin + 2)?; // parts[bin + 1] is the user's SID folder
    let item = item.to_ascii_lowercase();
    let mut key = item.strip_prefix('$')?.chars();
    let kind = key.next().filter(|c| matches!(c, 'r' | 'i'))?;
    let folder = parts[..=bin + 1].join("/").to_ascii_lowercase();
    let rest = parts[bin + 3..].join("/");
    Some((kind, (folder, key.as_str().to_string()), rest))
}

/// Renames `$R` items (and everything inside `$R` folders) to their original
/// path and drops the `$I` metadata files. Returns how many items were renamed.
pub fn restore_recycle_bin_names(
    dev: &dyn BlockDevice,
    entries: &mut Vec<RecoveredEntry>,
) -> usize {
    // (bin folder, lowercase "XXXXXX.ext") -> original path, from every $I file.
    let mut originals: HashMap<(String, String), String> = HashMap::new();
    for e in entries.iter() {
        if !e.path_contains("$recycle.bin/") {
            continue;
        }
        let Some(('i', key, rest)) = split_recycle_path(&e.rel_path) else {
            continue;
        };
        if !rest.is_empty() {
            continue;
        }
        let Ok(data) = read_entry_bytes(dev, e, 64 * 1024) else {
            continue;
        };
        if let Some(original) = parse_index_file(&data) {
            originals.insert(key, original);
        }
    }
    if originals.is_empty() {
        return 0;
    }

    let mut renamed = 0;
    entries.retain_mut(|e| {
        if !e.path_contains("$recycle.bin/") {
            return true;
        }
        let Some((kind, key, rest)) = split_recycle_path(&e.rel_path) else {
            return true;
        };
        let Some(original) = originals.get(&key) else {
            return true;
        };
        if kind == 'i' {
            // The note itself; anything else of that name is the user's.
            return !rest.is_empty();
        }
        let mut new_path = restored_path(original);
        if !rest.is_empty() {
            new_path = format!("{}/{}", new_path, rest);
        }
        let name = new_path
            .rsplit_once('/')
            .map_or(new_path.as_str(), |(_, n)| n);
        let ext = name
            .rsplit_once('.')
            .map(|(_, x)| x.to_ascii_lowercase())
            .unwrap_or_default();
        e.category = FileCategory::from_ext(&ext);
        e.ext = ext;
        e.rel_path = new_path;
        renamed += 1;
        true
    });
    renamed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{FileHealth, FilePayload, FileSystemKind};

    struct NoDev;
    impl BlockDevice for NoDev {
        fn read_at(&self, _: u64, _: usize) -> std::io::Result<Vec<u8>> {
            Ok(Vec::new())
        }
        fn total_size(&self) -> u64 {
            0
        }
        fn sector_size(&self) -> u32 {
            512
        }
    }

    fn index_v2(path: &str) -> Vec<u8> {
        let units: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut d = 2u64.to_le_bytes().to_vec();
        d.extend_from_slice(&1234u64.to_le_bytes());
        d.extend_from_slice(&0u64.to_le_bytes());
        d.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for u in units {
            d.extend_from_slice(&u.to_le_bytes());
        }
        d
    }

    fn entry(rel_path: &str, payload: FilePayload) -> RecoveredEntry {
        RecoveredEntry {
            id: 1,
            rel_path: rel_path.into(),
            ext: String::new(),
            size: 10,
            modified_unix: 0,
            fs_kind: FileSystemKind::Ntfs,
            health: FileHealth::Intact,
            category: FileCategory::Other,
            source: Default::default(),
            payload,
        }
    }

    #[test]
    fn index_file_versions_parse() {
        assert_eq!(
            parse_index_file(&index_v2(r"C:\a\b.txt")).as_deref(),
            Some(r"C:\a\b.txt")
        );

        let mut v1 = 1u64.to_le_bytes().to_vec();
        v1.extend_from_slice(&[0u8; 16]);
        let mut path = vec![0u8; 520];
        for (i, u) in r"D:\x.doc".encode_utf16().enumerate() {
            path[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        v1.extend_from_slice(&path);
        assert_eq!(parse_index_file(&v1).as_deref(), Some(r"D:\x.doc"));
        assert_eq!(parse_index_file(&[9u8; 40]), None);
    }

    #[test]
    fn recycle_bin_items_get_original_names() {
        let bin = "$Recycle.Bin/S-1-5-21-1";
        let mut entries = vec![
            entry(
                &format!("{}/$IAB12CD.jpg", bin),
                FilePayload::Inline(index_v2(r"C:\Users\me\Desktop\holiday.jpg")),
            ),
            entry(&format!("{}/$RAB12CD.jpg", bin), FilePayload::Empty),
            entry(
                &format!("{}/$IXY9.zip", bin),
                FilePayload::Inline(index_v2(r"C:\Work\Project")),
            ),
            entry(&format!("{}/$RXY9/src/main.rs", bin), FilePayload::Empty),
            entry("Users/me/other.txt", FilePayload::Empty),
        ];
        // Folder item: $RXY9 has no extension, its $I does (".zip" here is just a key).
        entries[2].rel_path = format!("{}/$IXY9", bin);

        let renamed = restore_recycle_bin_names(&NoDev, &mut entries);
        assert_eq!(renamed, 2);
        let paths: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "_RecycleBin/C/Users/me/Desktop/holiday.jpg",
                "_RecycleBin/C/Work/Project/src/main.rs",
                "Users/me/other.txt",
            ]
        );
        assert_eq!(entries[0].name(), "holiday.jpg");
        assert_eq!(entries[0].ext, "jpg");
        assert_eq!(entries[0].category, FileCategory::Images);
    }

    #[test]
    fn files_that_only_look_like_notes_stay() {
        let bin = "$Recycle.Bin/S-1-5-21-1";
        let note = || FilePayload::Inline(index_v2(r"C:\Work\Folder"));
        let mut entries = vec![
            entry(&format!("{bin}/$iABC123"), note()),
            entry(&format!("{bin}/$rabc123/$IABC123"), FilePayload::Empty),
            entry(
                &format!("{bin}/$rabc123/x/$Income.xlsx"),
                FilePayload::Empty,
            ),
            // Another user's file of the same number has no note.
            entry("$Recycle.Bin/S-1-5-21-2/$IABC123", FilePayload::Empty),
        ];
        assert_eq!(restore_recycle_bin_names(&NoDev, &mut entries), 2);
        let paths: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "_RecycleBin/C/Work/Folder/$IABC123",
                "_RecycleBin/C/Work/Folder/x/$Income.xlsx",
                "$Recycle.Bin/S-1-5-21-2/$IABC123",
            ]
        );
    }
}
