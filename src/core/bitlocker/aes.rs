//! AES (FIPS-197) with 128- and 256-bit keys, and the modes BitLocker uses:
//! CBC and XTS for sectors, CCM for its keys. Table-driven.

use std::sync::OnceLock;

struct Tables {
    sbox: [u8; 256],
    inv: [u8; 256],
    te: [[u32; 256]; 4],
    td: [[u32; 256]; 4],
}

fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1B } else { 0 }
}

fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut sbox = [0u8; 256];
        let mut inv = [0u8; 256];
        // The S-box: inverse in GF(2^8), then the affine map.
        for x in 0..=255u8 {
            let y = if x == 0 {
                0
            } else {
                (1..=255u8).find(|&y| mul(x, y) == 1).unwrap()
            };
            let s = y
                ^ y.rotate_left(1)
                ^ y.rotate_left(2)
                ^ y.rotate_left(3)
                ^ y.rotate_left(4)
                ^ 0x63;
            sbox[x as usize] = s;
            inv[s as usize] = x;
        }
        let mut te = [[0u32; 256]; 4];
        let mut td = [[0u32; 256]; 4];
        for x in 0..256 {
            let s = sbox[x];
            let e = u32::from_be_bytes([mul(s, 2), s, s, mul(s, 3)]);
            let i = inv[x];
            let d = u32::from_be_bytes([mul(i, 14), mul(i, 9), mul(i, 13), mul(i, 11)]);
            for r in 0..4 {
                te[r][x] = e.rotate_right(8 * r as u32);
                td[r][x] = d.rotate_right(8 * r as u32);
            }
        }
        Tables { sbox, inv, te, td }
    })
}

/// An expanded AES key.
pub struct Aes {
    rounds: usize,
    enc: [u32; 60],
    dec: [u32; 60],
}

impl Aes {
    /// A 16- or 32-byte key.
    pub fn new(key: &[u8]) -> Option<Aes> {
        let nk = match key.len() {
            16 => 4,
            32 => 8,
            _ => return None,
        };
        let t = tables();
        let rounds = nk + 6;
        let words = 4 * (rounds + 1);
        let mut enc = [0u32; 60];
        for (i, w) in key.chunks_exact(4).enumerate() {
            enc[i] = u32::from_be_bytes(w.try_into().unwrap());
        }
        let sub = |w: u32| {
            let b = w.to_be_bytes();
            u32::from_be_bytes(b.map(|x| t.sbox[x as usize]))
        };
        let mut rcon = 1u8;
        for i in nk..words {
            let mut w = enc[i - 1];
            if i % nk == 0 {
                w = sub(w.rotate_left(8)) ^ (u32::from(rcon) << 24);
                rcon = xtime(rcon);
            } else if nk == 8 && i % nk == 4 {
                w = sub(w);
            }
            enc[i] = enc[i - nk] ^ w;
        }
        // Equivalent inverse cipher: round keys reversed, the inner ones
        // through InvMixColumns.
        let mut dec = [0u32; 60];
        for r in 0..=rounds {
            for c in 0..4 {
                let w = enc[4 * (rounds - r) + c];
                dec[4 * r + c] = if r == 0 || r == rounds {
                    w
                } else {
                    let b = w.to_be_bytes();
                    t.td[0][t.sbox[b[0] as usize] as usize]
                        ^ t.td[1][t.sbox[b[1] as usize] as usize]
                        ^ t.td[2][t.sbox[b[2] as usize] as usize]
                        ^ t.td[3][t.sbox[b[3] as usize] as usize]
                };
            }
        }
        Some(Aes { rounds, enc, dec })
    }

    pub fn encrypt(&self, block: &mut [u8; 16]) {
        let t = tables();
        let k = &self.enc;
        let mut s = [0u32; 4];
        for c in 0..4 {
            s[c] = u32::from_be_bytes(block[4 * c..4 * c + 4].try_into().unwrap()) ^ k[c];
        }
        for r in 1..self.rounds {
            let mut n = [0u32; 4];
            for c in 0..4 {
                n[c] = t.te[0][(s[c] >> 24) as usize]
                    ^ t.te[1][((s[(c + 1) % 4] >> 16) & 0xFF) as usize]
                    ^ t.te[2][((s[(c + 2) % 4] >> 8) & 0xFF) as usize]
                    ^ t.te[3][(s[(c + 3) % 4] & 0xFF) as usize]
                    ^ k[4 * r + c];
            }
            s = n;
        }
        for c in 0..4 {
            let w = u32::from_be_bytes([
                t.sbox[(s[c] >> 24) as usize],
                t.sbox[((s[(c + 1) % 4] >> 16) & 0xFF) as usize],
                t.sbox[((s[(c + 2) % 4] >> 8) & 0xFF) as usize],
                t.sbox[(s[(c + 3) % 4] & 0xFF) as usize],
            ]) ^ k[4 * self.rounds + c];
            block[4 * c..4 * c + 4].copy_from_slice(&w.to_be_bytes());
        }
    }

    pub fn decrypt(&self, block: &mut [u8; 16]) {
        let t = tables();
        let k = &self.dec;
        let mut s = [0u32; 4];
        for c in 0..4 {
            s[c] = u32::from_be_bytes(block[4 * c..4 * c + 4].try_into().unwrap()) ^ k[c];
        }
        for r in 1..self.rounds {
            let mut n = [0u32; 4];
            for c in 0..4 {
                n[c] = t.td[0][(s[c] >> 24) as usize]
                    ^ t.td[1][((s[(c + 3) % 4] >> 16) & 0xFF) as usize]
                    ^ t.td[2][((s[(c + 2) % 4] >> 8) & 0xFF) as usize]
                    ^ t.td[3][(s[(c + 1) % 4] & 0xFF) as usize]
                    ^ k[4 * r + c];
            }
            s = n;
        }
        for c in 0..4 {
            let w = u32::from_be_bytes([
                t.inv[(s[c] >> 24) as usize],
                t.inv[((s[(c + 3) % 4] >> 16) & 0xFF) as usize],
                t.inv[((s[(c + 2) % 4] >> 8) & 0xFF) as usize],
                t.inv[(s[(c + 1) % 4] & 0xFF) as usize],
            ]) ^ k[4 * self.rounds + c];
            block[4 * c..4 * c + 4].copy_from_slice(&w.to_be_bytes());
        }
    }

    pub fn encrypt_copy(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut b = *block;
        self.encrypt(&mut b);
        b
    }
}

/// CBC decryption in place (`data` a multiple of 16 bytes).
pub fn cbc_decrypt(aes: &Aes, iv: &[u8; 16], data: &mut [u8]) {
    let mut prev = *iv;
    for chunk in data.chunks_exact_mut(16) {
        let block: &mut [u8; 16] = chunk.try_into().unwrap();
        let ct = *block;
        aes.decrypt(block);
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
        prev = ct;
    }
}

/// XTS decryption of one data unit in place; `tweak` is its number.
pub fn xts_decrypt(data_key: &Aes, tweak_key: &Aes, tweak: u64, data: &mut [u8]) {
    let mut t = [0u8; 16];
    t[..8].copy_from_slice(&tweak.to_le_bytes());
    tweak_key.encrypt(&mut t);
    for chunk in data.chunks_exact_mut(16) {
        let block: &mut [u8; 16] = chunk.try_into().unwrap();
        for (b, x) in block.iter_mut().zip(t) {
            *b ^= x;
        }
        data_key.decrypt(block);
        for (b, x) in block.iter_mut().zip(t) {
            *b ^= x;
        }
        // t *= x in GF(2^128), little-endian.
        let carry = t[15] >> 7;
        for i in (1..16).rev() {
            t[i] = (t[i] << 1) | (t[i - 1] >> 7);
        }
        t[0] = (t[0] << 1) ^ if carry != 0 { 0x87 } else { 0 };
    }
}

/// CCM (RFC 3610) with a 12-byte nonce and a 16-byte tag: the plaintext of
/// `data` if `tag` matches.
pub fn ccm_decrypt(aes: &Aes, nonce: &[u8; 12], tag: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    let counter = |i: u32| {
        let mut a = [0u8; 16];
        a[0] = 2; // L - 1, L = 3
        a[1..13].copy_from_slice(nonce);
        a[13..].copy_from_slice(&i.to_be_bytes()[1..]);
        aes.encrypt_copy(&a)
    };
    let mut out = data.to_vec();
    for (i, chunk) in out.chunks_mut(16).enumerate() {
        let s = counter(i as u32 + 1);
        for (b, k) in chunk.iter_mut().zip(s) {
            *b ^= k;
        }
    }
    // CBC-MAC over B0 and the message.
    let mut x = [0u8; 16];
    x[0] = 0x3A; // 8 * ((16 - 2) / 2) + (3 - 1)
    x[1..13].copy_from_slice(nonce);
    x[13..].copy_from_slice(&(out.len() as u32).to_be_bytes()[1..]);
    aes.encrypt(&mut x);
    for chunk in out.chunks(16) {
        for (b, m) in x.iter_mut().zip(chunk) {
            *b ^= m;
        }
        aes.encrypt(&mut x);
    }
    let s0 = counter(0);
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= x[i] ^ s0[i] ^ tag[i];
    }
    (diff == 0).then_some(out)
}
