//! BitLocker: unlocks a volume with its password or recovery key, and reads
//! it decrypted.
//!
//! The volume's metadata (kept three times) holds the volume master key
//! (VMK), encrypted once for each way of unlocking: with a key stretched from
//! the password or the 48-digit recovery key, or with a clear key when
//! BitLocker is suspended. The VMK decrypts the full volume encryption key
//! (FVEK), which decrypts the sectors: AES-CBC (with the Elephant diffuser on
//! Windows 7 and older volumes) or AES-XTS (Windows 10 and later).
//! Supported: Windows 7 and later, and BitLocker To Go drives. Not supported:
//! Windows Vista volumes, startup keys (.BEK files) and TPM-only protection.

use std::io;
use std::sync::Arc;

use crate::core::device::BlockDevice;
use crate::core::verify::Sha256;

pub mod aes;
use aes::Aes;

/// The BitLocker identifier in a volume's boot sector.
const FVE_GUID: [u8; 16] = [
    0x3B, 0xD6, 0x67, 0x49, 0x29, 0x2E, 0xD8, 0x4A, 0x83, 0x99, 0xF6, 0xA3, 0x39, 0xE3, 0xD0, 0x01,
];
/// Each metadata copy takes this much space; it reads as zeros.
const METADATA_SIZE: u64 = 64 * 1024;

const PROTECT_CLEAR: u16 = 0x0000;
const PROTECT_RECOVERY: u16 = 0x0800;
const PROTECT_PASSWORD: u16 = 0x2000;

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("BitLocker: {msg}"))
}

/// Where the metadata copies are, from the boot sector: Windows 7 and later
/// volumes ("-FVE-FS-") and BitLocker To Go drives ("MSWIN4.1").
fn metadata_offsets(boot: &[u8]) -> Option<[u64; 3]> {
    if boot.len() < 512 {
        return None;
    }
    let at = if &boot[3..11] == b"-FVE-FS-" && boot[0xA0..0xB0] == FVE_GUID {
        0xB0
    } else if &boot[3..11] == b"MSWIN4.1" && boot[0x1A8..0x1B8] == FVE_GUID {
        0x1B8
    } else {
        return None;
    };
    Some([le64(boot, at), le64(boot, at + 8), le64(boot, at + 16)])
}

/// Whether `boot` is the first sector of a BitLocker volume (any version).
pub fn is_bitlocker(boot: &[u8]) -> bool {
    boot.len() >= 11 && (&boot[3..11] == b"-FVE-FS-" || metadata_offsets(boot).is_some())
}

// ---------------------------------------------------------------- metadata

/// One metadata entry: its type, value type and value (after the 8-byte
/// entry header).
struct Entry<'a> {
    kind: u16,
    value_type: u16,
    data: &'a [u8],
}

fn entries(mut b: &[u8]) -> Vec<Entry<'_>> {
    let mut out = Vec::new();
    while b.len() >= 8 {
        let size = usize::from(le16(b, 0));
        if size < 8 || size > b.len() {
            break;
        }
        out.push(Entry {
            kind: le16(b, 2),
            value_type: le16(b, 4),
            data: &b[8..size],
        });
        b = &b[size..];
    }
    out
}

struct Metadata {
    method: u16,
    encrypted_size: u64,
    /// The first sectors of the volume are kept here, encrypted.
    header_offset: u64,
    header_size: u64,
    offsets: [u64; 3],
    entries: Vec<u8>,
}

fn read_metadata(dev: &dyn BlockDevice, at: u64) -> Option<Metadata> {
    let b = dev.read_at(at, METADATA_SIZE as usize).ok()?;
    if b.len() < 112 || &b[0..8] != b"-FVE-FS-" || le16(&b, 10) < 2 {
        return None;
    }
    let m = &b[64..];
    let size = le32(m, 0) as usize;
    if size < 48 || size > m.len() {
        return None;
    }
    let mut md = Metadata {
        method: le16(m, 36),
        encrypted_size: le64(&b, 16),
        header_offset: le64(&b, 56),
        header_size: u64::from(le32(&b, 28)) * 512,
        offsets: [le64(&b, 32), le64(&b, 40), le64(&b, 48)],
        entries: m[48..size].to_vec(),
    };
    // An "offset and size" entry says exactly where the volume header is.
    for e in entries(&md.entries) {
        if e.kind == 0x000F && e.value_type == 0x000F && e.data.len() >= 16 {
            md.header_offset = le64(e.data, 0);
            md.header_size = le64(e.data, 8);
        }
    }
    Some(md)
}

/// The key BitLocker stretches from a password or recovery key and a salt.
fn stretch(initial: &[u8; 32], salt: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 88];
    block[32..64].copy_from_slice(initial);
    block[64..80].copy_from_slice(&salt[..16]);
    for count in 0..0x10_0000u64 {
        block[80..88].copy_from_slice(&count.to_le_bytes());
        let h = Sha256::digest(&block);
        block[..32].copy_from_slice(&h);
    }
    block[..32].try_into().unwrap()
}

/// The 16-byte key a recovery key stands for: 8 groups of 6 digits, each a
/// multiple of 11.
fn recovery_key(s: &str) -> Option<[u8; 16]> {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != 48
        || s.chars()
            .any(|c| !(c.is_ascii_digit() || c == '-' || c.is_whitespace()))
    {
        return None;
    }
    let mut key = [0u8; 16];
    for i in 0..8 {
        let g: u32 = digits[6 * i..6 * i + 6].parse().ok()?;
        if !g.is_multiple_of(11) || g / 11 > 0xFFFF {
            return None;
        }
        key[2 * i..2 * i + 2].copy_from_slice(&((g / 11) as u16).to_le_bytes());
    }
    Some(key)
}

/// Decrypts an AES-CCM entry value (nonce, tag, data) with `key`.
fn unwrap(key: &[u8], value: &[u8]) -> Option<Vec<u8>> {
    if value.len() < 28 {
        return None;
    }
    let aes = Aes::new(key)?;
    let nonce: [u8; 12] = value[0..12].try_into().ok()?;
    let tag: [u8; 16] = value[12..28].try_into().ok()?;
    aes::ccm_decrypt(&aes, &nonce, &tag, &value[28..])
}

/// The key in a decrypted key entry: its method and bytes.
fn key_of(blob: &[u8]) -> Option<(u16, Vec<u8>)> {
    (blob.len() >= 12 + 16).then(|| (le16(blob, 8), blob[12..].to_vec()))
}

/// What unlocks a volume.
pub enum Secret<'a> {
    /// A password, or a 48-digit recovery key (told apart by their form).
    Text(&'a str),
    /// None: only a suspended volume (clear key) unlocks.
    None,
}

/// The volume master key, from a protector the secret opens.
fn vmk(md: &Metadata, secret: &Secret) -> Result<Vec<u8>, &'static str> {
    let mut had = (false, false);
    for e in entries(&md.entries) {
        if e.kind != 0x0002 || e.value_type != 0x0008 || e.data.len() < 28 {
            continue;
        }
        let protection = le16(e.data, 26);
        let nested = entries(&e.data[28..]);
        let ccm = nested.iter().find(|n| n.value_type == 0x0005);
        let Some(ccm) = ccm else { continue };
        let key: Option<[u8; 32]> = match (protection, secret) {
            (PROTECT_CLEAR, _) => nested
                .iter()
                .find(|n| n.value_type == 0x0001 && n.data.len() >= 4 + 32)
                .map(|n| n.data[4..36].try_into().unwrap()),
            (PROTECT_PASSWORD | PROTECT_RECOVERY, Secret::Text(text)) => {
                let salt = nested
                    .iter()
                    .find(|n| n.value_type == 0x0003 && n.data.len() >= 20)
                    .map(|n| &n.data[4..20]);
                let Some(salt) = salt else { continue };
                if protection == PROTECT_RECOVERY {
                    had.1 = true;
                    recovery_key(text).map(|k| stretch(&Sha256::digest(&k), salt))
                } else {
                    had.0 = true;
                    if recovery_key(text).is_some() {
                        None
                    } else {
                        let utf16: Vec<u8> =
                            text.encode_utf16().flat_map(u16::to_le_bytes).collect();
                        let h = Sha256::digest(&Sha256::digest(&utf16));
                        Some(stretch(&h, salt))
                    }
                }
            }
            _ => None,
        };
        if let Some(blob) = key.and_then(|k| unwrap(&k, ccm.data)) {
            if let Some((_, k)) = key_of(&blob) {
                return Ok(k[..32.min(k.len())].to_vec());
            }
        }
    }
    Err(match (secret, had) {
        (Secret::None, _) => "the volume is locked; enter its password or recovery key",
        (_, (false, false)) => "the volume can't be unlocked with a password or recovery key",
        _ => "wrong password or recovery key",
    })
}

// ---------------------------------------------------------------- the device

enum Cipher {
    /// AES-CBC; with the Elephant diffuser when it has a tweak key.
    Cbc {
        fvek: Aes,
        tweak: Option<Aes>,
    },
    Xts {
        data: Aes,
        tweak: Aes,
    },
}

/// What decrypts a volume.
pub struct Keys {
    cipher: Cipher,
    encrypted_size: u64,
    header_offset: u64,
    header_size: u64,
    metadata: [u64; 3],
}

/// Unlocks the BitLocker volume `dev` with `secret`.
pub fn unlock(dev: &dyn BlockDevice, secret: &Secret) -> io::Result<Keys> {
    let boot = dev.read_at(0, 512)?;
    let offsets = metadata_offsets(&boot).ok_or_else(|| {
        err(if is_bitlocker(&boot) {
            "volumes from Windows Vista are not supported"
        } else {
            "not a BitLocker volume"
        })
    })?;
    let md = offsets
        .iter()
        .find_map(|&o| read_metadata(dev, o))
        .ok_or_else(|| err("its metadata is damaged"))?;
    let vmk = vmk(&md, secret).map_err(err)?;
    let fvek_entry = entries(&md.entries)
        .into_iter()
        .find(|e| e.kind == 0x0003 && e.value_type == 0x0005)
        .ok_or_else(|| err("no volume key"))?;
    let blob = unwrap(&vmk, fvek_entry.data).ok_or_else(|| err("the volume key does not open"))?;
    let (method, key) = key_of(&blob).ok_or_else(|| err("the volume key is damaged"))?;
    let method = if method != 0 { method } else { md.method };
    let aes = |r: std::ops::Range<usize>| {
        key.get(r)
            .and_then(Aes::new)
            .ok_or_else(|| err("the volume key is too short"))
    };
    let cipher = match method {
        0x8000 => Cipher::Cbc {
            fvek: aes(0..16)?,
            tweak: Some(aes(32..48)?),
        },
        0x8001 => Cipher::Cbc {
            fvek: aes(0..32)?,
            tweak: Some(aes(32..64)?),
        },
        0x8002 => Cipher::Cbc {
            fvek: aes(0..16)?,
            tweak: None,
        },
        0x8003 => Cipher::Cbc {
            fvek: aes(0..32)?,
            tweak: None,
        },
        0x8004 => Cipher::Xts {
            data: aes(0..16)?,
            tweak: aes(16..32)?,
        },
        0x8005 => Cipher::Xts {
            data: aes(0..32)?,
            tweak: aes(32..64)?,
        },
        _ => return Err(err("unknown encryption method")),
    };
    Ok(Keys {
        cipher,
        encrypted_size: md.encrypted_size,
        header_offset: md.header_offset,
        header_size: md.header_size,
        metadata: md.offsets,
    })
}

fn rotl(x: u32, r: u32) -> u32 {
    x.rotate_left(r)
}

/// The Elephant diffuser, decryption: diffuser B, then A.
fn diffuser_decrypt(sector: &mut [u8]) {
    let n = sector.len() / 4;
    let mut v: Vec<u32> = sector
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    const RB: [u32; 4] = [0, 10, 0, 25];
    for _ in 0..3 {
        for i in 0..n {
            let x = v[(i + 2) % n] ^ rotl(v[(i + 5) % n], RB[i % 4]);
            v[i] = v[i].wrapping_add(x);
        }
    }
    const RA: [u32; 4] = [9, 0, 13, 0];
    for _ in 0..5 {
        for i in 0..n {
            let x = v[(i + n - 2) % n] ^ rotl(v[(i + n - 5) % n], RA[i % 4]);
            v[i] = v[i].wrapping_add(x);
        }
    }
    for (c, w) in sector.as_chunks_mut::<4>().0.iter_mut().zip(v) {
        *c = w.to_le_bytes();
    }
}

impl Keys {
    /// Decrypts the sector stored at volume offset `at`, in place.
    fn decrypt(&self, at: u64, sector: &mut [u8]) {
        match &self.cipher {
            Cipher::Cbc { fvek, tweak } => {
                let mut block_key = [0u8; 16];
                block_key[..8].copy_from_slice(&at.to_le_bytes());
                let iv = fvek.encrypt_copy(&block_key);
                aes::cbc_decrypt(fvek, &iv, sector);
                if let Some(t) = tweak {
                    diffuser_decrypt(sector);
                    let mut key = [0u8; 32];
                    key[..16].copy_from_slice(&t.encrypt_copy(&block_key));
                    block_key[15] = 0x80;
                    key[16..].copy_from_slice(&t.encrypt_copy(&block_key));
                    for (i, b) in sector.iter_mut().enumerate() {
                        *b ^= key[i % 32];
                    }
                }
            }
            Cipher::Xts { data, tweak } => {
                aes::xts_decrypt(data, tweak, at / sector.len() as u64, sector);
            }
        }
    }
}

/// A BitLocker volume read decrypted.
pub struct BitLockerDevice {
    inner: Arc<dyn BlockDevice>,
    keys: Arc<Keys>,
    sector: u64,
}

impl BitLockerDevice {
    pub fn new(inner: Arc<dyn BlockDevice>, keys: Arc<Keys>) -> Self {
        let sector = u64::from(inner.sector_size().clamp(512, 4096));
        BitLockerDevice {
            inner,
            keys,
            sector,
        }
    }
}

impl BlockDevice for BitLockerDevice {
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let total = self.total_size();
        let end = (offset + len as u64).min(total);
        if offset >= end {
            return Ok(Vec::new());
        }
        let s = self.sector;
        let first = offset / s * s;
        let mut out = Vec::with_capacity((end - offset) as usize);
        let mut at = first;
        let k = &self.keys;
        while at < end {
            // A run of sectors read and decrypted alike.
            let in_header = at < k.header_size;
            let run_end = if in_header {
                k.header_size.min(end.next_multiple_of(s))
            } else {
                end.next_multiple_of(s).min(total.next_multiple_of(s))
            };
            let stored = if in_header { k.header_offset + at } else { at };
            let mut buf = self.inner.read_at(stored, (run_end - at) as usize)?;
            buf.resize((run_end - at) as usize, 0);
            for (i, sector) in buf.chunks_mut(s as usize).enumerate() {
                let logical = at + i as u64 * s;
                let pos = stored + i as u64 * s;
                if k.metadata
                    .iter()
                    .any(|&m| m > 0 && (m..m + METADATA_SIZE).contains(&logical))
                {
                    sector.fill(0);
                } else if pos < k.encrypted_size && sector.len() == s as usize {
                    k.decrypt(pos, sector);
                }
            }
            let from = offset.max(at) - at;
            let to = end.min(run_end) - at;
            out.extend_from_slice(&buf[from as usize..to as usize]);
            at = run_end;
        }
        Ok(out)
    }

    fn total_size(&self) -> u64 {
        self.inner.total_size()
    }

    fn sector_size(&self) -> u32 {
        self.inner.sector_size()
    }
}

#[cfg(test)]
mod tests;
