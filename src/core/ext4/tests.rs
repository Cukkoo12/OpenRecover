//! Tests build small ext images in memory (there is no `mkfs` on every OS the
//! tests run on) and scan them through the same entry point the app uses.

use super::*;
use crate::core::device::detect_filesystem;
use crate::core::freespace::AllocMap;
use crate::core::recover::read_entry_bytes;

struct MemDev(Vec<u8>);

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

/// A journal transaction: sequence number and the (fs block, copy) pairs it logged.
type Tx = (u32, Vec<(u32, Vec<u8>)>);

const IPG: u32 = 64;
const ISZ: usize = 256;
const MODE_REG: u16 = 0x81A4;
const MODE_DIR: u16 = 0x41ED;
const FT_REG: u8 = 1;
const FT_DIR: u8 = 2;

fn put_le16(d: &mut [u8], o: usize, v: u16) {
    d[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put_le32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put_be32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_be_bytes());
}
fn put_be16(d: &mut [u8], o: usize, v: u16) {
    d[o..o + 2].copy_from_slice(&v.to_be_bytes());
}

fn pattern(n: usize, seed: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 + seed) as u8).collect()
}

#[derive(Clone, Copy)]
struct Opts {
    bs: usize,
    bpg: u32,
    groups: u32,
    /// Group descriptor size (32, or 64 and up with the 64bit feature).
    desc: usize,
    meta_bg: bool,
    /// Room for superblock + descriptor copies in the groups that keep one
    /// (filled in by [`Img::write_backups`]); not with `meta_bg`.
    backups: bool,
}

impl Opts {
    fn new(bs: usize) -> Opts {
        Opts {
            bs,
            bpg: if bs == 1024 { 2048 } else { 1024 },
            groups: 2,
            desc: 32,
            meta_bg: false,
            backups: false,
        }
    }
}

struct Img {
    o: Opts,
    first_data: u32,
    d: Vec<u8>,
    /// Next free block of each group, relative to the group's first block.
    cursor: Vec<u32>,
    /// Mixed into every inode's generation number.
    salt: u32,
}

fn sb_in_group(g: u32) -> bool {
    g <= 1
        || is_power_of(u64::from(g), 3)
        || is_power_of(u64::from(g), 5)
        || is_power_of(u64::from(g), 7)
}

impl Img {
    fn new(o: Opts) -> Img {
        let first_data = if o.bs == 1024 { 1 } else { 0 };
        let total = first_data + o.groups * o.bpg;
        let mut img = Img {
            o,
            first_data,
            d: vec![0; total as usize * o.bs],
            cursor: vec![0; o.groups as usize],
            salt: 0,
        };
        let itb = (IPG as usize * ISZ / o.bs) as u32;
        for g in 0..o.groups {
            let used = img.pre_blocks(g) + 2 + itb;
            img.cursor[g as usize] = used;
            for rel in 0..used {
                img.set_block_bit(img.first(g) + rel, true);
            }
        }
        img.write_superblock();
        img.write_descriptors();
        for ino in 1..=10 {
            img.set_inode_bit(ino, true);
        }
        img
    }

    fn wide(&self) -> bool {
        self.o.desc >= 64
    }
    fn first(&self, g: u32) -> u32 {
        self.first_data + g * self.o.bpg
    }
    fn per_desc_block(&self) -> u32 {
        (self.o.bs / self.o.desc) as u32
    }
    fn gdt_blocks(&self) -> u32 {
        self.o.groups.div_ceil(self.per_desc_block())
    }
    /// Blocks before the bitmaps: superblock copy and descriptor block.
    fn pre_blocks(&self, g: u32) -> u32 {
        if !self.o.meta_bg {
            return if g == 0 {
                2
            } else if self.o.backups && sb_in_group(g) {
                1 + self.gdt_blocks()
            } else {
                0
            };
        }
        u32::from(sb_in_group(g)) + u32::from(g.is_multiple_of(self.per_desc_block()))
    }
    fn bb(&self, g: u32) -> u32 {
        self.first(g) + self.pre_blocks(g)
    }
    fn ib(&self, g: u32) -> u32 {
        self.bb(g) + 1
    }
    fn it(&self, g: u32) -> u32 {
        self.bb(g) + 2
    }
    fn blk(&self, b: u32) -> usize {
        b as usize * self.o.bs
    }

    fn write_superblock(&mut self) {
        let (o, first) = (self.o, self.first_data);
        let wide = self.wide();
        let sb = &mut self.d[1024..2048];
        put_le32(sb, 0, o.groups * IPG);
        put_le32(sb, 4, first + o.groups * o.bpg);
        put_le32(sb, 0x14, first);
        put_le32(sb, 0x18, (o.bs / 1024).trailing_zeros());
        put_le32(sb, 0x1C, (o.bs / 1024).trailing_zeros());
        put_le32(sb, 0x20, o.bpg);
        put_le32(sb, 0x24, o.bpg);
        put_le32(sb, 0x28, IPG);
        put_le16(sb, 0x38, MAGIC);
        put_le16(sb, 0x3A, 1);
        put_le32(sb, 0x4C, 1);
        put_le32(sb, 0x54, 11);
        put_le16(sb, 0x58, ISZ as u16);
        put_le32(sb, 0x5C, 0x20);
        let mut incompat = 0x2 | 0x40;
        if wide {
            incompat |= 0x80;
            put_le16(sb, 0xFE, o.desc as u16);
        }
        if o.meta_bg {
            incompat |= 0x10;
        }
        put_le32(sb, 0x60, incompat);
        put_le32(sb, 0x64, 0x3);
    }

    fn desc_pos(&self, g: u32) -> usize {
        let dpb = self.per_desc_block();
        if self.o.meta_bg {
            let m = g / dpb;
            let first_group = m * dpb;
            let blk = self.first(first_group) + u32::from(sb_in_group(first_group));
            self.blk(blk) + (g % dpb) as usize * self.o.desc
        } else {
            self.blk(self.first_data + 1) + g as usize * self.o.desc
        }
    }

    fn write_descriptors(&mut self) {
        for g in 0..self.o.groups {
            let at = self.desc_pos(g);
            let (bb, ib, it) = (self.bb(g), self.ib(g), self.it(g));
            put_le32(&mut self.d, at, bb);
            put_le32(&mut self.d, at + 4, ib);
            put_le32(&mut self.d, at + 8, it);
            put_le16(&mut self.d, at + 0x10, 1);
        }
    }

    /// Turns on `metadata_csum` and checksums the superblock and descriptors.
    fn enable_metadata_csum(&mut self) {
        let rc = le32(&self.d, 1024 + 0x64) | RO_COMPAT_METADATA_CSUM;
        put_le32(&mut self.d, 1024 + 0x64, rc);
        for i in 0..16 {
            self.d[1024 + 0x68 + i] = 0xA0 + i as u8;
        }
        self.seal();
    }

    /// Recomputes the checksums of the primary superblock and descriptors.
    fn seal(&mut self) {
        if le32(&self.d, 1024 + 0x64) & RO_COMPAT_METADATA_CSUM == 0 {
            return;
        }
        let seed = crc32c_raw(!0, &self.d[1024 + 0x68..1024 + 0x78]);
        for g in 0..self.o.groups {
            let at = self.desc_pos(g);
            let mut c = crc32c_raw(seed, &g.to_le_bytes());
            c = crc32c_raw(c, &self.d[at..at + 0x1E]);
            c = crc32c_raw(c, &[0, 0]);
            c = crc32c_raw(c, &self.d[at + 0x20..at + self.o.desc]);
            put_le16(&mut self.d, at + 0x1E, c as u16);
        }
        let c = crc32c_raw(!0, &self.d[1024..1024 + 0x3FC]);
        put_le32(&mut self.d, 1024 + 0x3FC, c);
    }

    /// Copies the superblock and the descriptor table into every group that
    /// keeps a backup (call last: the copies are taken as they are now).
    fn write_backups(&mut self) {
        assert!(self.o.backups && !self.o.meta_bg);
        self.seal();
        let sb = self.d[1024..2048].to_vec();
        let gdt: Vec<u8> = (0..self.gdt_blocks())
            .flat_map(|i| self.block(self.first_data + 1 + i))
            .collect();
        for g in 1..self.o.groups {
            if !sb_in_group(g) {
                continue;
            }
            let mut copy = sb.clone();
            put_le16(&mut copy, 0x5A, g as u16);
            if le32(&copy, 0x64) & RO_COMPAT_METADATA_CSUM != 0 {
                let c = crc32c_raw(!0, &copy[..0x3FC]);
                put_le32(&mut copy, 0x3FC, c);
            }
            let at = self.blk(self.first(g));
            self.d[at..at + 1024].copy_from_slice(&copy);
            self.put(self.first(g) + 1, &gdt);
        }
    }

    fn set_group_flags(&mut self, g: u32, flags: u16) {
        let at = self.desc_pos(g);
        put_le16(&mut self.d, at + 0x12, flags);
    }

    fn set_ro_compat(&mut self, v: u32) {
        put_le32(&mut self.d, 1024 + 0x64, v);
    }

    fn set_block_bit(&mut self, blk: u32, used: bool) {
        let rel = blk - self.first_data;
        let (g, bit) = (rel / self.o.bpg, rel % self.o.bpg);
        let at = self.blk(self.bb(g)) + (bit / 8) as usize;
        if used {
            self.d[at] |= 1 << (bit % 8);
        } else {
            self.d[at] &= !(1 << (bit % 8));
        }
    }

    fn set_inode_bit(&mut self, ino: u32, used: bool) {
        let (g, bit) = ((ino - 1) / IPG, (ino - 1) % IPG);
        let at = self.blk(self.ib(g)) + (bit / 8) as usize;
        if used {
            self.d[at] |= 1 << (bit % 8);
        } else {
            self.d[at] &= !(1 << (bit % 8));
        }
    }

    /// `n` contiguous blocks in group `g`, marked used.
    fn alloc(&mut self, g: u32, n: u32) -> u32 {
        let rel = self.cursor[g as usize];
        assert!(rel + n <= self.o.bpg, "test image group is full");
        self.cursor[g as usize] += n;
        let b = self.first(g) + rel;
        for i in 0..n {
            self.set_block_bit(b + i, true);
        }
        b
    }

    fn put(&mut self, blk: u32, data: &[u8]) {
        let at = self.blk(blk);
        self.d[at..at + data.len()].copy_from_slice(data);
    }

    fn block(&self, blk: u32) -> Vec<u8> {
        self.d[self.blk(blk)..self.blk(blk + 1)].to_vec()
    }

    fn inode_off(&self, ino: u32) -> usize {
        let g = (ino - 1) / IPG;
        self.blk(self.it(g)) + ((ino - 1) % IPG) as usize * ISZ
    }

    /// Block of the inode table holding `ino`.
    fn itable_block_of(&self, ino: u32) -> u32 {
        let g = (ino - 1) / IPG;
        self.it(g) + (((ino - 1) % IPG) as usize * ISZ / self.o.bs) as u32
    }

    #[allow(clippy::too_many_arguments)]
    fn write_inode(
        &mut self,
        ino: u32,
        mode: u16,
        size: u64,
        links: u16,
        dtime: u32,
        flags: u32,
        iblock: &[u8; 60],
    ) {
        let off = self.inode_off(ino);
        let salt = self.salt;
        let i = &mut self.d[off..off + ISZ];
        i.fill(0);
        put_le16(i, 0, mode);
        put_le32(i, 4, size as u32);
        put_le32(i, 0x10, 1_700_000_000 + ino);
        put_le32(i, 0x14, dtime);
        put_le16(i, 0x1A, links);
        put_le32(i, 0x20, flags);
        i[0x28..0x28 + 60].copy_from_slice(iblock);
        put_le32(i, 0x64, ino * 7 + salt);
        put_le32(i, 0x6C, (size >> 32) as u32);
        put_le16(i, 0x80, 32);
        self.set_inode_bit(ino, links > 0);
    }

    fn extent_header(entries: u16, max: u16, depth: u16) -> [u8; 12] {
        let mut h = [0u8; 12];
        put_le16(&mut h, 0, EXTENT_MAGIC);
        put_le16(&mut h, 2, entries);
        put_le16(&mut h, 4, max);
        put_le16(&mut h, 6, depth);
        h
    }

    /// An inode's `i_block` with a depth-0 extent tree; `exts` = (first block, raw length, start).
    fn extent_root(exts: &[(u32, u16, u64)]) -> [u8; 60] {
        let mut b = [0u8; 60];
        b[..12].copy_from_slice(&Self::extent_header(exts.len() as u16, 4, 0));
        for (i, &(l, len, start)) in exts.iter().enumerate() {
            let e = &mut b[12 + i * 12..24 + i * 12];
            put_le32(e, 0, l);
            put_le16(e, 4, len);
            put_le16(e, 6, (start >> 32) as u16);
            put_le32(e, 8, start as u32);
        }
        b
    }

    /// `i_block` of a depth-1 tree: one index entry to a leaf block in group `g`.
    fn extent_root_deep(&mut self, g: u32, exts: &[(u32, u16, u64)]) -> [u8; 60] {
        let leaf = self.alloc(g, 1);
        let mut blk = vec![0u8; self.o.bs];
        let max = ((self.o.bs - 12) / 12) as u16;
        blk[..12].copy_from_slice(&Self::extent_header(exts.len() as u16, max, 0));
        for (i, &(l, len, start)) in exts.iter().enumerate() {
            let e = &mut blk[12 + i * 12..24 + i * 12];
            put_le32(e, 0, l);
            put_le16(e, 4, len);
            put_le16(e, 6, (start >> 32) as u16);
            put_le32(e, 8, start as u32);
        }
        self.put(leaf, &blk);
        let mut b = [0u8; 60];
        b[..12].copy_from_slice(&Self::extent_header(1, 4, 1));
        put_le32(&mut b, 12, 0);
        put_le32(&mut b, 16, leaf);
        b
    }

    /// Writes `content` into fresh contiguous blocks of group `g`.
    fn data(&mut self, g: u32, content: &[u8]) -> (u32, u32) {
        let n = content.len().div_ceil(self.o.bs).max(1) as u32;
        let b = self.alloc(g, n);
        self.put(b, content);
        (b, n)
    }

    /// A regular file mapped by one extent.
    fn file(&mut self, ino: u32, g: u32, content: &[u8]) -> u32 {
        let (b, n) = self.data(g, content);
        let root = Self::extent_root(&[(0, n as u16, u64::from(b))]);
        self.write_inode(ino, MODE_REG, content.len() as u64, 1, 0, FL_EXTENTS, &root);
        b
    }

    /// An ext2-style file: direct pointers, then a single indirect block.
    fn file_indirect(&mut self, ino: u32, g: u32, content: &[u8]) -> u32 {
        let (b, n) = self.data(g, content);
        let mut iblock = [0u8; 60];
        for i in 0..n.min(12) {
            put_le32(&mut iblock, i as usize * 4, b + i);
        }
        if n > 12 {
            let ind = self.alloc(g, 1);
            let mut blk = vec![0u8; self.o.bs];
            for i in 12..n {
                put_le32(&mut blk, (i - 12) as usize * 4, b + i);
            }
            self.put(ind, &blk);
            put_le32(&mut iblock, 48, ind);
        }
        self.write_inode(ino, MODE_REG, content.len() as u64, 1, 0, 0, &iblock);
        b
    }

    /// A file stored in the inode (`i_block`, and the `system.data` attribute past 60 bytes).
    fn file_inline(&mut self, ino: u32, content: &[u8]) {
        let mut iblock = [0u8; 60];
        let head = content.len().min(60);
        iblock[..head].copy_from_slice(&content[..head]);
        self.write_inode(
            ino,
            MODE_REG,
            content.len() as u64,
            1,
            0,
            FL_INLINE_DATA,
            &iblock,
        );
        if content.len() > 60 {
            let rest = &content[60..];
            let off = self.inode_off(ino);
            let i = &mut self.d[off..off + ISZ];
            let start = 128 + 32;
            put_le32(i, start, 0xEA02_0000);
            let e = start + 4;
            i[e] = 4; // name length
            i[e + 1] = 7; // "system." prefix
            put_le16(i, e + 2, 32); // value offset, from the first entry
            put_le32(i, e + 8, rest.len() as u32);
            i[e + 16..e + 20].copy_from_slice(b"data");
            i[e + 32..e + 32 + rest.len()].copy_from_slice(rest);
        }
    }

    /// Entries packed into one block; the last one covers the rest.
    fn pack_dir(&self, entries: &[(u32, &str, u8)]) -> Vec<u8> {
        let mut b = vec![0u8; self.o.bs];
        let mut p = 0;
        for (i, &(ino, name, ft)) in entries.iter().enumerate() {
            let need = (8 + name.len() + 3) & !3;
            let rec = if i + 1 == entries.len() {
                self.o.bs - p
            } else {
                need
            };
            put_le32(&mut b, p, ino);
            put_le16(&mut b, p + 4, rec as u16);
            b[p + 6] = name.len() as u8;
            b[p + 7] = ft;
            b[p + 8..p + 8 + name.len()].copy_from_slice(name.as_bytes());
            p += rec;
        }
        b
    }

    /// A directory in one block of group `g`; returns the block.
    fn dir(&mut self, ino: u32, g: u32, entries: &[(u32, &str, u8)]) -> u32 {
        let blk = self.alloc(g, 1);
        let data = self.pack_dir(entries);
        self.put(blk, &data);
        let root = Self::extent_root(&[(0, 1, u64::from(blk))]);
        self.write_inode(ino, MODE_DIR, self.o.bs as u64, 2, 0, FL_EXTENTS, &root);
        blk
    }

    /// Removes `name` from a directory block the way the kernel does: the
    /// previous entry swallows it (or, for the first entry, its inode number is cleared).
    fn unlink_entry(&mut self, dir_blk: u32, name: &str) {
        let base = self.blk(dir_blk);
        let (mut p, mut prev) = (0usize, None::<usize>);
        while p < self.o.bs {
            let rec = le16(&self.d, base + p + 4) as usize;
            let nl = self.d[base + p + 6] as usize;
            if &self.d[base + p + 8..base + p + 8 + nl] == name.as_bytes() {
                match prev {
                    Some(q) => {
                        let merged = le16(&self.d, base + q + 4) as usize + rec;
                        put_le16(&mut self.d, base + q + 4, merged as u16);
                    }
                    None => put_le32(&mut self.d, base + p, 0),
                }
                return;
            }
            prev = Some(p);
            p += rec;
        }
        panic!("entry {name} not found");
    }

    /// Like [`Img::unlink_entry`], but as kernels since 5.10 do it: the
    /// removed entry's bytes are zeroed, the name goes with them.
    fn wipe_entry(&mut self, dir_blk: u32, name: &str) {
        let base = self.blk(dir_blk);
        let (mut p, mut prev) = (0usize, None::<usize>);
        while p < self.o.bs {
            let rec = le16(&self.d, base + p + 4) as usize;
            let nl = self.d[base + p + 6] as usize;
            if &self.d[base + p + 8..base + p + 8 + nl] == name.as_bytes() {
                match prev {
                    Some(q) => {
                        let merged = le16(&self.d, base + q + 4) as usize + rec;
                        put_le16(&mut self.d, base + q + 4, merged as u16);
                        self.d[base + p..base + p + rec].fill(0);
                    }
                    None => {
                        put_le32(&mut self.d, base + p, 0);
                        self.d[base + p + 6..base + p + rec].fill(0);
                    }
                }
                return;
            }
            prev = Some(p);
            p += rec;
        }
        panic!("entry {name} not found");
    }

    /// Marks a file deleted the way ext2/3 leave it: data and block map intact.
    fn delete_keep_map(&mut self, ino: u32, blocks: std::ops::Range<u32>) {
        let off = self.inode_off(ino);
        put_le32(&mut self.d, off + 0x14, 1_700_100_000);
        put_le16(&mut self.d, off + 0x1A, 0);
        self.set_inode_bit(ino, false);
        for b in blocks {
            self.set_block_bit(b, false);
        }
    }

    /// ...and the way ext4 leaves it: size cleared and the extent tree emptied.
    fn delete_clear_map(&mut self, ino: u32, blocks: std::ops::Range<u32>) {
        self.delete_keep_map(ino, blocks);
        let off = self.inode_off(ino);
        put_le32(&mut self.d, off + 4, 0);
        put_le16(&mut self.d, off + 0x28 + 2, 0); // eh_entries
    }

    /// Adds a journal (inode 8) holding `txs`: (sequence, [(fs block, copy)]).
    fn add_journal(&mut self, g: u32, txs: &[Tx], incompat: u32) {
        let bs = self.o.bs;
        let jblocks = 64u32;
        let jb = self.alloc(g, jblocks);
        let mut jsb = vec![0u8; bs];
        put_be32(&mut jsb, 0, JBD2_MAGIC);
        put_be32(&mut jsb, 4, 4);
        put_be32(&mut jsb, 12, bs as u32);
        put_be32(&mut jsb, 16, jblocks);
        put_be32(&mut jsb, 20, 1);
        put_be32(&mut jsb, 24, txs.last().map_or(1, |t| t.0 + 1));
        put_be32(&mut jsb, 40, incompat);
        self.put(jb, &jsb);

        let (csum3, is64) = (incompat & 0x10 != 0, incompat & 2 != 0);
        let mut j = 1u32;
        for (seq, blocks) in txs {
            let mut desc = vec![0u8; bs];
            put_be32(&mut desc, 0, JBD2_MAGIC);
            put_be32(&mut desc, 4, 1);
            put_be32(&mut desc, 8, *seq);
            let mut off = 12;
            for (k, (fsblk, data)) in blocks.iter().enumerate() {
                let (first, last) = (k == 0, k + 1 == blocks.len());
                let mut copy = data.clone();
                let escaped = be32(&copy, 0) == JBD2_MAGIC;
                if escaped {
                    copy[..4].fill(0);
                }
                let mut flags = u32::from(escaped);
                flags |= if first { 0 } else { 2 };
                flags |= if last { 8 } else { 0 };
                put_be32(&mut desc, off, *fsblk);
                if csum3 {
                    put_be32(&mut desc, off + 4, flags);
                    off += 16;
                } else {
                    put_be16(&mut desc, off + 6, flags as u16);
                    off += if is64 { 12 } else { 8 };
                }
                if first {
                    off += 16;
                }
                self.put(jb + j + 1 + k as u32, &copy);
            }
            self.put(jb + j, &desc);
            let mut commit = vec![0u8; bs];
            put_be32(&mut commit, 0, JBD2_MAGIC);
            put_be32(&mut commit, 4, 2);
            put_be32(&mut commit, 8, *seq);
            self.put(jb + j + 1 + blocks.len() as u32, &commit);
            j += blocks.len() as u32 + 2;
        }
        let root = Self::extent_root(&[(0, jblocks as u16, u64::from(jb))]);
        self.write_inode(
            8,
            MODE_REG,
            u64::from(jblocks) * bs as u64,
            1,
            0,
            FL_EXTENTS,
            &root,
        );
        let c = le32(&self.d, 1024 + 0x5C) | COMPAT_HAS_JOURNAL;
        put_le32(&mut self.d, 1024 + 0x5C, c);
        put_le32(&mut self.d, 1024 + 0xE0, 8);
    }

    fn dev(&self) -> Arc<dyn BlockDevice> {
        Arc::new(MemDev(self.d.clone()))
    }

    fn scan(&self, existing: bool, names: bool) -> (Vec<RecoveredEntry>, Vec<String>) {
        crate::core::scan_filesystem(
            &self.dev(),
            FileSystemKind::Ext4,
            existing,
            names,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("ext4 has a scanner")
        .expect("scan succeeds")
    }

    fn content(&self, e: &RecoveredEntry) -> Vec<u8> {
        read_entry_bytes(&MemDev(self.d.clone()), e, usize::MAX).unwrap()
    }
}

fn find<'a>(entries: &'a [RecoveredEntry], path: &str) -> &'a RecoveredEntry {
    entries
        .iter()
        .find(|e| e.rel_path == path)
        .unwrap_or_else(|| {
            panic!(
                "{path} not listed; got {:?}",
                entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
            )
        })
}

fn has(entries: &[RecoveredEntry], path: &str) -> bool {
    entries.iter().any(|e| e.rel_path == path)
}

/// A volume with a root, a `docs` folder and a few files, ready for a test to
/// add to. Returns the image; inode numbers: root 2, docs 12.
fn basic(bs: usize) -> Img {
    let mut img = Img::new(Opts::new(bs));
    img.dir(
        2,
        0,
        &[
            (2, ".", FT_DIR),
            (2, "..", FT_DIR),
            (12, "docs", FT_DIR),
            (13, "hello.txt", FT_REG),
        ],
    );
    img.file(13, 0, b"Hello ext4!");
    img
}

// ------------------------------------------------------------------- tests

#[test]
fn detects_ext_volumes_of_every_block_size() {
    for bs in [1024, 4096] {
        let img = Img::new(Opts::new(bs));
        assert_eq!(
            detect_filesystem(&MemDev(img.d.clone())),
            FileSystemKind::Ext4
        );
        assert!(is_ext_superblock(&img.d[1024..2048]));
    }
    assert_eq!(
        detect_filesystem(&MemDev(vec![0; 1 << 20])),
        FileSystemKind::Unknown
    );
    // Right magic but no geometry: not a file system.
    let mut junk = vec![0u8; 4096];
    junk[1024 + 56] = 0x53;
    junk[1024 + 57] = 0xEF;
    assert_eq!(detect_filesystem(&MemDev(junk)), FileSystemKind::Unknown);
}

#[test]
fn lists_existing_files_with_paths_and_content() {
    for bs in [1024, 4096] {
        let mut img = Img::new(Opts::new(bs));
        let big = pattern(14 * bs - 100, 3);
        let sparse_a = pattern(2 * bs, 5);
        let inline_long = pattern(100, 9);
        img.dir(
            2,
            0,
            &[
                (2, ".", FT_DIR),
                (2, "..", FT_DIR),
                (12, "docs", FT_DIR),
                (13, "hello.txt", FT_REG),
                (14, "ext2style.bin", FT_REG),
                (15, "tree.bin", FT_REG),
                (16, "tiny.txt", FT_REG),
                (17, "inline_long.bin", FT_REG),
                (18, "empty", FT_REG),
                (19, "link", 7),
            ],
        );
        img.dir(
            12,
            0,
            &[
                (12, ".", FT_DIR),
                (2, "..", FT_DIR),
                (20, "note.txt", FT_REG),
                (21, "in_group_1.dat", FT_REG),
            ],
        );
        img.file(13, 0, b"Hello ext4!");
        img.file_indirect(14, 0, &big);
        // Depth-1 tree: data, hole, uninitialized extent (must read as zeros), data.
        let a = img.data(0, &sparse_a).0;
        let junk = img.data(0, &vec![0xAA; bs]).0;
        let c = img.data(0, &pattern(bs, 7)).0;
        let root = img.extent_root_deep(
            0,
            &[
                (0, 2, u64::from(a)),
                (4, 32768 + 1, u64::from(junk)),
                (5, 1, u64::from(c)),
            ],
        );
        img.write_inode(15, MODE_REG, 6 * bs as u64, 1, 0, FL_EXTENTS, &root);
        img.file_inline(16, b"tiny");
        img.file_inline(17, &inline_long);
        img.write_inode(18, MODE_REG, 0, 1, 0, 0, &[0; 60]);
        img.write_inode(19, 0xA1FF, 4, 1, 0, 0, &[0; 60]);
        img.file(20, 0, b"a note");
        img.file(21, 1, b"from the second group");

        let (entries, _) = img.scan(true, false);
        assert!(entries.iter().all(|e| e.fs_kind == FileSystemKind::Ext4));
        let want = |path: &str, want: &[u8]| {
            let e = find(&entries, path);
            assert_eq!(e.health, FileHealth::Existing, "{path}");
            assert_eq!(e.size, want.len() as u64, "{path}");
            assert_eq!(img.content(e), want, "{path} at block size {bs}");
        };
        want("hello.txt", b"Hello ext4!");
        want("ext2style.bin", &big);
        let mut tree = sparse_a.clone();
        tree.extend(vec![0u8; 2 * bs]); // hole (blocks 2, 3)
        tree.extend(vec![0u8; bs]); // uninitialized extent
        tree.extend(pattern(bs, 7));
        want("tree.bin", &tree);
        want("tiny.txt", b"tiny");
        want("inline_long.bin", &inline_long);
        want("docs/note.txt", b"a note");
        want("docs/in_group_1.dat", b"from the second group");
        assert_eq!(find(&entries, "empty").health, FileHealth::ZeroByte);
        assert!(!has(&entries, "link"), "symlinks are not files");
        let e = find(&entries, "hello.txt");
        assert_eq!(e.source, EntrySource::Ext4Inode(13));
        assert_eq!(e.modified_unix, 1_700_000_013);

        // Without "list existing" nothing live is shown.
        let (none, warnings) = img.scan(false, false);
        assert!(none.is_empty());
        assert!(warnings
            .iter()
            .any(|w| w.starts_with("No deleted ext2/3/4")));
    }
}

#[test]
fn deleted_name_in_slack_with_intact_map_is_recovered() {
    for bs in [1024, 4096] {
        let mut img = basic(bs);
        let docs = img.dir(
            12,
            0,
            &[
                (12, ".", FT_DIR),
                (2, "..", FT_DIR),
                (30, "keep.txt", FT_REG),
                (31, "gone.txt", FT_REG),
                (32, "old.bin", FT_REG),
                (33, "last.txt", FT_REG),
            ],
        );
        img.file(30, 0, b"keep me");
        let gone = pattern(3 * bs + 17, 1);
        let b31 = img.file(31, 0, &gone);
        let old = pattern(13 * bs, 2);
        let b32 = img.file_indirect(32, 0, &old);
        img.file(33, 0, b"last");
        img.unlink_entry(docs, "gone.txt");
        img.unlink_entry(docs, "old.bin");
        img.delete_keep_map(31, b31..b31 + 4);
        img.delete_keep_map(32, b32..b32 + 13);
        // the indirect block is free too
        img.set_block_bit(b32 + 13, false);

        let (entries, _) = img.scan(false, false);
        assert_eq!(
            entries.len(),
            2,
            "{:?}",
            entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
        );
        let e = find(&entries, "docs/gone.txt");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(e.source, EntrySource::Ext4Inode(31));
        assert_eq!(img.content(e), gone);
        let e = find(&entries, "docs/old.bin");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(img.content(e), old);
        assert!(!has(&entries, "docs/keep.txt"));

        // With the inode bitmap and the block bitmap saying "taken", the same
        // names are an overwritten file.
        img.set_block_bit(b31 + 1, true);
        let (entries, _) = img.scan(false, false);
        assert_eq!(
            find(&entries, "docs/gone.txt").health,
            FileHealth::Overwritten
        );
    }
}

#[test]
fn zeroed_inode_is_rebuilt_from_the_newest_valid_journal_copy() {
    // Plain 32-bit tags, then 64-bit tags with checksum v3.
    for (bs, incompat) in [(1024, 0u32), (4096, 0x2 | 0x10)] {
        let mut img = basic(bs);
        let docs = img.dir(
            12,
            0,
            &[
                (12, ".", FT_DIR),
                (2, "..", FT_DIR),
                (30, "keep.txt", FT_REG),
                (31, "photo.jpg", FT_REG),
            ],
        );
        img.file(30, 0, b"keep me");
        let mut photo = vec![0xFF, 0xD8, 0xFF, 0xE0];
        photo.extend(pattern(2 * bs, 4));
        let b31 = img.file(31, 0, &photo);
        let table = img.itable_block_of(31);
        let alive = img.block(table);
        img.delete_clear_map(31, b31..b31 + 3);
        let wiped = img.block(table);
        img.unlink_entry(docs, "photo.jpg");
        // Older transaction: the file alive. Newer one: already wiped.
        img.add_journal(
            0,
            &[(5, vec![(table, alive)]), (6, vec![(table, wiped)])],
            incompat,
        );

        let (entries, warnings) = img.scan(false, false);
        let e = find(&entries, "docs/photo.jpg");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(e.source, EntrySource::Ext4Journal(31));
        assert_eq!(e.size, photo.len() as u64);
        assert_eq!(img.content(e), photo);
        assert!(warnings
            .iter()
            .any(|w| w.starts_with("ext4 journal: 1 files")));

        // The same volume without a journal: only the name is left.
        let mut no_journal = img.d.clone();
        put_le32(&mut no_journal, 1024 + 0x5C, 0x20);
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(no_journal));
        let run = |names| {
            crate::core::scan_filesystem(
                &dev,
                FileSystemKind::Ext4,
                false,
                names,
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap()
            .unwrap()
            .0
        };
        assert!(run(false).iter().all(|e| e.rel_path != "docs/photo.jpg"));
        let names = run(true);
        let e = find(&names, "docs/photo.jpg");
        assert_eq!(e.health, FileHealth::NameOnly);
        assert!(matches!(e.payload, FilePayload::Empty));
    }
}

#[test]
fn reused_inode_is_not_taken_for_the_deleted_file() {
    let mut img = basic(1024);
    let docs = img.dir(
        12,
        0,
        &[
            (12, ".", FT_DIR),
            (2, "..", FT_DIR),
            (40, "old.txt", FT_REG),
            (41, "other.txt", FT_REG),
        ],
    );
    img.file(41, 0, b"other");
    // old.txt (inode 40) lived, was deleted, and inode 40 now belongs to a new file.
    img.salt = 1;
    let old_blk = img.file(40, 0, b"the old content");
    let table = img.itable_block_of(40);
    let old_copy = img.block(table);
    img.salt = 2;
    img.file(40, 0, b"brand new file!");
    img.unlink_entry(docs, "old.txt");
    // The journal holds the old file (seq 3) and, newer, the new owner (seq 4).
    let new_copy = img.block(table);
    img.add_journal(
        0,
        &[(3, vec![(table, old_copy)]), (4, vec![(table, new_copy)])],
        0,
    );
    let _ = old_blk;

    let (entries, _) = img.scan(false, true);
    let e = find(&entries, "docs/old.txt");
    assert_eq!(e.source, EntrySource::Ext4Journal(40));
    assert_eq!(img.content(e), b"the old content");

    // Without the journal there is no way to tell: the name is not listed
    // (it is not name-only either, the inode is alive).
    let mut plain = img.d.clone();
    put_le32(&mut plain, 1024 + 0x5C, 0x20);
    let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(plain));
    let (entries, _) = crate::core::scan_filesystem(
        &dev,
        FileSystemKind::Ext4,
        false,
        true,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap()
    .unwrap();
    assert!(!has(&entries, "docs/old.txt"));
}

#[test]
fn names_without_data_are_name_only_and_noise_is_hidden() {
    let mut img = basic(1024);
    let docs = img.dir(
        12,
        0,
        &[
            (12, ".", FT_DIR),
            (2, "..", FT_DIR),
            (30, "keep.txt", FT_REG),
            (31, "lost report.doc", FT_REG),
            (32, "scratch.tmp", FT_REG),
            (33, "first.txt", FT_REG),
        ],
    );
    img.file(30, 0, b"keep me");
    let b31 = img.file(31, 0, &pattern(2000, 1));
    let b32 = img.file(32, 0, &pattern(100, 1));
    img.file(33, 0, b"x");
    img.delete_clear_map(31, b31..b31 + 2);
    img.delete_clear_map(32, b32..b32 + 1);
    img.unlink_entry(docs, "lost report.doc");
    img.unlink_entry(docs, "scratch.tmp");

    let (entries, warnings) = img.scan(false, false);
    assert!(entries.is_empty(), "names are opt-in");
    assert!(!warnings.iter().any(|w| w.starts_with("Name-only")));

    let (entries, warnings) = img.scan(false, true);
    assert_eq!(entries.len(), 1);
    let e = find(&entries, "docs/lost report.doc");
    assert_eq!(e.health, FileHealth::NameOnly);
    assert_eq!(e.source, EntrySource::Ext4Inode(31));
    assert_eq!(e.fs_kind, FileSystemKind::Ext4);
    assert!(
        warnings.iter().any(|w| w.contains("1 shown, 1 hidden")),
        "{warnings:?}"
    );
}

#[test]
fn first_entry_of_a_block_keeps_its_name_but_not_its_inode() {
    let mut img = basic(1024);
    // The root's first entry is "." and cannot go; use a folder whose first
    // entry is a file (as in a directory block after the first one).
    let d = img.dir(
        12,
        0,
        &[(34, "first.txt", FT_REG), (35, "second.txt", FT_REG)],
    );
    img.unlink_entry(d, "first.txt");
    let (entries, _) = img.scan(false, true);
    let e = find(&entries, "docs/first.txt");
    assert_eq!(e.health, FileHealth::NameOnly);
    assert_eq!(e.source, EntrySource::Ext4Inode(0));
    assert_eq!(e.source.to_string(), "ext4 dir entry");
}

#[test]
fn htree_directories_are_read_without_phantom_entries() {
    for bs in [1024, 4096] {
        let mut img = Img::new(Opts::new(bs));
        img.dir(
            2,
            0,
            &[(2, ".", FT_DIR), (2, "..", FT_DIR), (12, "big", FT_DIR)],
        );
        // Block 0: dx root ("." and ".." entries, then the hash tree header and
        // entries inside ".."'s record); blocks 1 and 2: leaves.
        let root_blk = img.alloc(0, 3);
        let mut root = vec![0u8; bs];
        put_le32(&mut root, 0, 12);
        put_le16(&mut root, 4, 12);
        root[6] = 1;
        root[7] = FT_DIR;
        root[8] = b'.';
        put_le32(&mut root, 12, 2);
        put_le16(&mut root, 16, (bs - 12) as u16);
        root[18] = 2;
        root[19] = FT_DIR;
        root[20..22].copy_from_slice(b"..");
        // dx_root_info at 24: hash version 1, info length 8, no extra levels.
        root[28] = 1;
        root[29] = 8;
        // limit / count / block of the first entry, then (hash, block) pairs.
        // The second pair is built to look like a removed directory entry
        // (inode 20, name "A") if anyone parsed the header as names.
        put_le16(&mut root, 32, 100);
        put_le16(&mut root, 34, 3);
        put_le32(&mut root, 36, 1);
        put_le32(&mut root, 40, 20);
        put_le32(&mut root, 44, 0x0101_000C);
        put_le32(&mut root, 48, 0x41);
        put_le32(&mut root, 52, 2);
        img.put(root_blk, &root);
        let leaf1 = img.pack_dir(&[(50, "alpha.txt", FT_REG), (51, "beta.txt", FT_REG)]);
        let leaf2 = img.pack_dir(&[(52, "gamma.txt", FT_REG)]);
        img.put(root_blk + 1, &leaf1);
        img.put(root_blk + 2, &leaf2);
        let map = Img::extent_root(&[(0, 3, u64::from(root_blk))]);
        img.write_inode(
            12,
            MODE_DIR,
            3 * bs as u64,
            2,
            0,
            FL_EXTENTS | FL_INDEX,
            &map,
        );
        for (ino, content) in [(50, "a"), (51, "b"), (52, "c")] {
            img.file(ino, 0, content.as_bytes());
        }
        let (entries, _) = img.scan(true, true);
        let mut names: Vec<_> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["big/alpha.txt", "big/beta.txt", "big/gamma.txt"]);
    }
}

#[test]
fn freed_inodes_with_data_are_listed_by_inode() {
    let mut img = basic(1024);
    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xDB];
    jpg.extend(pattern(1500, 6));
    let b = img.file(25, 0, &jpg);
    img.delete_keep_map(25, b..b + 2);
    // A freed inode with nothing left, and a live-looking one: not listed.
    img.write_inode(26, MODE_REG, 0, 0, 1_700_100_000, 0, &[0; 60]);
    img.set_inode_bit(26, false);
    let (entries, _) = img.scan(false, false);
    assert_eq!(
        entries.len(),
        1,
        "{:?}",
        entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
    );
    let e = find(&entries, "_ext4_inodes/inode_25.jpg");
    assert_eq!(e.health, FileHealth::Intact);
    assert_eq!(img.content(e), jpg);
    assert_eq!(e.category, FileCategory::from_ext("jpg"));
}

#[test]
fn zeroed_data_of_a_deleted_file_is_reported_as_trim() {
    let mut img = basic(1024);
    let b = img.file(25, 0, &vec![0u8; 3000]);
    img.delete_keep_map(25, b..b + 3);
    let (entries, _) = img.scan(false, false);
    assert_eq!(
        find(&entries, "_ext4_inodes/inode_25").health,
        FileHealth::LikelyTrimmedZero
    );
}

#[test]
fn sixty_four_bit_descriptors_and_meta_bg_are_followed() {
    let mut o = Opts::new(1024);
    o.desc = 64;
    o.bpg = 1024;
    // 1 KiB blocks / 512-byte descriptors = 2 per block: group 2 starts a new
    // meta group whose descriptor block sits at that group's first block.
    o.desc = 512;
    o.groups = 3;
    o.meta_bg = true;
    let mut img = Img::new(o);
    img.dir(
        2,
        0,
        &[
            (2, ".", FT_DIR),
            (2, "..", FT_DIR),
            (2 * IPG + 1, "far.txt", FT_REG),
        ],
    );
    img.file(2 * IPG + 1, 2, b"third group");
    let (entries, _) = img.scan(true, false);
    let e = find(&entries, "far.txt");
    assert_eq!(img.content(e), b"third group");

    // Plain 64-byte descriptors with the 64bit feature.
    let mut o = Opts::new(4096);
    o.desc = 64;
    let mut img = Img::new(o);
    img.dir(
        2,
        0,
        &[
            (2, ".", FT_DIR),
            (2, "..", FT_DIR),
            (12, "x.txt", FT_REG),
            (IPG + 3, "y.txt", FT_REG),
        ],
    );
    img.file(12, 0, b"wide");
    img.file(IPG + 3, 1, b"second");
    let (entries, _) = img.scan(true, false);
    assert_eq!(img.content(find(&entries, "x.txt")), b"wide");
    assert_eq!(img.content(find(&entries, "y.txt")), b"second");
}

#[test]
fn free_space_map_follows_the_block_bitmaps() {
    for bs in [1024, 4096] {
        let mut img = Img::new(Opts::new(bs));
        img.dir(
            2,
            0,
            &[(2, ".", FT_DIR), (2, "..", FT_DIR), (12, "f.bin", FT_REG)],
        );
        let f = img.file(12, 0, &pattern(2 * bs, 1));
        let g1_file = img.file(IPG + 1, 1, b"in group one");
        let dev = img.dev();
        let map = AllocMap::build(&dev, FileSystemKind::Ext4).expect("ext4 allocation map");
        let at = |blk: u32| u64::from(blk) * bs as u64;
        assert!(map.is_used(0), "boot area / superblock");
        assert!(
            map.is_used(at(img.bb(0))) && map.is_used(at(img.it(0))),
            "metadata"
        );
        assert!(map.is_used(at(f)) && map.is_used(at(f + 1)), "file blocks");
        assert!(map.is_used(at(g1_file)), "file in the second group");
        assert!(map.is_used(at(img.it(1))), "inode table of group 1");
        let free0 = img.first(0) + img.cursor[0];
        let free1 = img.first(1) + img.cursor[1];
        assert!(
            !map.is_used(at(free0)) && !map.is_used(at(free0 + 7)),
            "free blocks"
        );
        assert!(!map.is_used(at(free1 + 3)));
        assert!(
            !map.is_used(at(img.first(1) + img.o.bpg - 1)),
            "last block of the volume"
        );
        assert_eq!(map.cluster_size_at(at(f)), Some(bs as u64));
    }
}

#[test]
fn uninitialized_block_groups_are_free_except_their_metadata() {
    let mut img = Img::new(Opts::new(4096));
    img.set_ro_compat(0x3 | RO_COMPAT_GDT_CSUM);
    // Garbage where the bitmap would be: a BLOCK_UNINIT group must not read it.
    let bb1 = img.bb(1);
    img.put(bb1, &[0xFF; 4096]);
    img.set_group_flags(1, GD_BLOCK_UNINIT | GD_INODE_UNINIT);
    let dev = img.dev();
    let map = AllocMap::build(&dev, FileSystemKind::Ext4).expect("map");
    let at = |blk: u32| u64::from(blk) * 4096;
    assert!(map.is_used(at(img.bb(1))) && map.is_used(at(img.it(1))));
    assert!(!map.is_used(at(img.first(1) + 40)));
    assert!(!map.is_used(at(img.first(1) + img.o.bpg - 1)));
    // An unreadable group (descriptor pointing outside the device) counts as used.
    let mut img = Img::new(Opts::new(4096));
    let at1 = img.desc_pos(1);
    put_le32(&mut img.d, at1, 0xFFFF_FF00);
    let dev = img.dev();
    let map = AllocMap::build(&dev, FileSystemKind::Ext4).expect("map");
    assert!(map.is_used(at(img.first(1) + 40)));
}

#[test]
fn bit_copy_handles_unaligned_starts() {
    // 1 KiB volumes number group 0's blocks from 1: the group's bitmap lands
    // one bit into the volume map.
    let mut dst = vec![0u8; 4];
    copy_bits(&mut dst, 1, &[0b1010_1011, 0b0000_0111], 11);
    assert_eq!(dst, [0b0101_0110, 0b0000_1111, 0, 0]);
    let mut dst = vec![0u8; 4];
    copy_bits(&mut dst, 16, &[0xFF, 0xFF], 12);
    assert_eq!(dst, [0, 0, 0xFF, 0x0F]);
}

#[test]
fn descriptor_tags_follow_the_journal_features() {
    let hdr = |b: &mut Vec<u8>| {
        put_be32(b, 0, JBD2_MAGIC);
        put_be32(b, 4, 1);
    };
    // 32-bit tags: 8 bytes, the first followed by a UUID.
    let mut d = vec![0u8; 1024];
    hdr(&mut d);
    put_be32(&mut d, 12, 1000);
    put_be16(&mut d, 12 + 6, 0); // first: new UUID
    put_be32(&mut d, 12 + 8 + 16, 2000);
    put_be16(&mut d, 12 + 8 + 16 + 6, 2 | 8); // same UUID, last
    assert_eq!(parse_descriptor_tags(&d, 0), [(1000, false), (2000, false)]);

    // 64-bit with checksum v2: 14-byte tags and a block tail.
    let mut d = vec![0u8; 1024];
    hdr(&mut d);
    put_be32(&mut d, 12, 7);
    put_be32(&mut d, 12 + 8, 1);
    put_be16(&mut d, 12 + 6, 1 | 8); // escaped, last
    assert_eq!(parse_descriptor_tags(&d, 2 | 8), [((1 << 32) | 7, true)]);

    // Checksum v3: 16-byte tags with 32-bit flags.
    let mut d = vec![0u8; 1024];
    hdr(&mut d);
    put_be32(&mut d, 12, 5);
    put_be32(&mut d, 12 + 4, 0);
    put_be32(&mut d, 12 + 16 + 16, 6);
    put_be32(&mut d, 12 + 16 + 16 + 4, 2);
    put_be32(&mut d, 12 + 16 + 16 + 16, 9);
    put_be32(&mut d, 12 + 16 + 16 + 16 + 4, 2 | 8);
    assert_eq!(
        parse_descriptor_tags(&d, 0x10),
        [(5, false), (6, false), (9, false)]
    );
}

#[test]
fn escaped_journal_blocks_get_their_magic_back() {
    let mut img = basic(1024);
    img.file(30, 0, b"x");
    let table = img.itable_block_of(30);
    let mut copy = img.block(table);
    copy[..4].copy_from_slice(&JBD2_MAGIC.to_be_bytes());
    img.add_journal(0, &[(4, vec![(table, copy.clone())])], 0);
    let dev = MemDev(img.d.clone());
    let mut fs = Fs::open(&dev).unwrap();
    let j = load_journal(&fs, &AtomicBool::new(false), &mut |_| {}, &mut Vec::new()).unwrap();
    let c = j.copies[&u64::from(table)][0];
    assert!(c.escaped && c.seq == 4);
    fs.journal = Some(j);
    assert_eq!(*fs.journal_block(c).unwrap(), copy);
}

#[test]
fn newest_journal_copy_comes_first_and_copies_are_bounded() {
    let mut img = basic(1024);
    img.file(30, 0, b"x");
    let table = img.itable_block_of(30);
    let blk = img.block(table);
    let txs: Vec<_> = (1..=20).map(|s| (s, vec![(table, blk.clone())])).collect();
    img.add_journal(0, &txs, 0);
    let dev = MemDev(img.d.clone());
    let fs = Fs::open(&dev).unwrap();
    let j = load_journal(&fs, &AtomicBool::new(false), &mut |_| {}, &mut Vec::new()).unwrap();
    let seqs: Vec<u32> = j.copies[&u64::from(table)].iter().map(|c| c.seq).collect();
    assert_eq!(seqs.len(), MAX_COPIES_PER_BLOCK);
    assert_eq!(seqs[0], 20);
    assert!(seqs.windows(2).all(|w| w[0] > w[1]));
}

#[test]
fn cancel_stops_the_scan() {
    let img = basic(1024);
    let cancel = AtomicBool::new(true);
    let (entries, _) = crate::core::scan_filesystem(
        &img.dev(),
        FileSystemKind::Ext4,
        true,
        true,
        &cancel,
        &mut |_| {},
    )
    .unwrap()
    .unwrap();
    assert!(entries.is_empty());
}

#[test]
fn unsupported_volumes_say_why() {
    let mut img = Img::new(Opts::new(4096));
    img.set_ro_compat(0x3 | RO_COMPAT_BIGALLOC);
    let err = Fs::open(&MemDev(img.d.clone()))
        .err()
        .expect("bigalloc is refused");
    assert!(err.to_string().contains("bigalloc"));
    // Still recognised as ext, so the user gets this message instead of "unknown file system".
    assert_eq!(
        detect_filesystem(&MemDev(img.d.clone())),
        FileSystemKind::Ext4
    );
    assert!(volume_allocation(&MemDev(img.d.clone())).is_none());
}

#[test]
fn sources_and_kinds_round_trip_through_saved_scans() {
    use crate::core::session::{load_session, save_session};
    use crate::core::types::{BusKind, DeviceInfo};
    let device = DeviceInfo {
        id: "img:x".into(),
        display_name: "x".into(),
        mount_point: None,
        volume_label: String::new(),
        fs_kind: FileSystemKind::Ext4,
        bus_kind: BusKind::ImageFile,
        is_removable: true,
        is_physical_partition: false,
        total_bytes: 1,
        free_bytes: 0,
        sector_size: 512,
        base_offset: 0,
        part_length: 0,
        raw_device_path: "x".into(),
        physical_disk_number: None,
    };
    let mut img = basic(1024);
    img.file(30, 0, b"x");
    let (entries, _) = img.scan(true, false);
    let mut entries = entries;
    entries[0].source = EntrySource::Ext4Journal(31);
    let path = std::env::temp_dir().join(format!("openrecover_ext4_{}.orscan", std::process::id()));
    save_session(&path, &device, 0.5, &[], &entries).unwrap();
    let loaded = load_session(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(loaded.device.fs_kind, FileSystemKind::Ext4);
    assert_eq!(loaded.entries[0].fs_kind, FileSystemKind::Ext4);
    assert_eq!(loaded.entries[0].source, EntrySource::Ext4Journal(31));
}

#[test]
fn files_of_a_deleted_folder_are_found_through_its_journaled_inode() {
    let mut img = basic(1024);
    let root_blk = img.dir(
        2,
        0,
        &[
            (2, ".", FT_DIR),
            (2, "..", FT_DIR),
            (13, "hello.txt", FT_REG),
            (60, "olddir", FT_DIR),
        ],
    );
    img.file(13, 0, b"Hello ext4!");
    let dir_blk = img.dir(
        60,
        0,
        &[(60, ".", FT_DIR), (2, "..", FT_DIR), (61, "a.txt", FT_REG)],
    );
    let content = pattern(1500, 8);
    let b = img.file(61, 0, &content);
    let table = img.itable_block_of(60);
    let alive = img.block(table);
    // rmdir: the folder's inode is wiped (its block map and size are gone) and
    // freed, and so is the file inside, whose inode keeps its map (ext2 style).
    img.delete_clear_map(60, dir_blk..dir_blk + 1);
    img.delete_keep_map(61, b..b + 2);
    img.unlink_entry(root_blk, "olddir");
    img.add_journal(0, &[(9, vec![(table, alive)])], 0);

    let (entries, _) = img.scan(false, false);
    let e = find(&entries, "olddir/a.txt");
    assert_eq!(e.health, FileHealth::Intact);
    assert_eq!(e.source, EntrySource::Ext4Inode(61));
    assert_eq!(img.content(e), content);
    // Its journal-recovered folder counts in the summary.
    assert_eq!(entries.len(), 1);
}

#[test]
fn names_wiped_by_the_kernel_come_back_from_journaled_folder_blocks() {
    // 4096: tags with checksum v3; 1024: plain tags.
    for (bs, incompat) in [(1024, 0u32), (4096, 0x2 | 0x10)] {
        let mut img = basic(bs);
        let docs = img.dir(
            12,
            0,
            &[
                (12, ".", FT_DIR),
                (2, "..", FT_DIR),
                (30, "keep.txt", FT_REG),
                (31, "photo.jpg", FT_REG),
                (32, "empty.bin", FT_REG),
            ],
        );
        img.file(30, 0, b"keep me");
        let content = pattern(2 * bs, 4);
        let b31 = img.file(31, 0, &content);
        img.file(32, 0, b"");
        let table = img.itable_block_of(31);
        let alive_table = img.block(table);
        let alive_dir = img.block(docs);
        img.delete_clear_map(31, b31..b31 + 2);
        img.delete_keep_map(32, 0..0);
        img.wipe_entry(docs, "photo.jpg");
        img.wipe_entry(docs, "empty.bin");
        img.add_journal(
            0,
            &[(7, vec![(table, alive_table), (docs, alive_dir)])],
            incompat,
        );

        // The wiped block alone says nothing about the name...
        let (entries, _) = img.scan(false, true);
        let e = find(&entries, "docs/photo.jpg");
        assert_eq!(e.health, FileHealth::Intact);
        assert_eq!(e.source, EntrySource::Ext4Journal(31));
        assert_eq!(img.content(e), content);
        assert_eq!(
            find(&entries, "docs/empty.bin").health,
            FileHealth::NameOnly
        );
        assert!(!has(&entries, "docs/keep.txt"));

        // ...and without the journal copy the name is gone for good.
        let mut no_journal = img.d.clone();
        put_le32(&mut no_journal, 1024 + 0x5C, 0x20);
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(no_journal));
        let (entries, _) = crate::core::scan_filesystem(
            &dev,
            FileSystemKind::Ext4,
            false,
            true,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap()
        .unwrap();
        assert!(!has(&entries, "docs/photo.jpg"));
    }
}

#[test]
fn a_journal_copy_that_is_not_a_folder_block_is_ignored() {
    let mut img = basic(1024);
    let docs = img.dir(
        12,
        0,
        &[(12, ".", FT_DIR), (2, "..", FT_DIR), (30, "a.txt", FT_REG)],
    );
    img.file(30, 0, b"hello");
    // Looks like an entry for a file, but its rec_len does not chain to the block end.
    let mut junk = vec![0u8; 1024];
    put_le32(&mut junk, 0, 31);
    put_le16(&mut junk, 4, 20);
    junk[6] = 5;
    junk[7] = FT_REG;
    junk[8..13].copy_from_slice(b"b.txt");
    img.add_journal(0, &[(7, vec![(docs, junk)])], 0);
    let (entries, _) = img.scan(true, true);
    assert!(!has(&entries, "docs/b.txt"));
    assert!(has(&entries, "docs/a.txt"));
}

#[test]
fn names_of_an_inline_folder_come_back_from_its_journaled_inode() {
    let mut img = basic(1024);
    img.dir(
        2,
        0,
        &[(2, ".", FT_DIR), (2, "..", FT_DIR), (12, "docs", FT_DIR)],
    );
    // An inline folder: parent inode number, then entries over the rest of i_block.
    let inline_dir = |entries: &[(u32, &str)]| -> [u8; 60] {
        let mut b = [0u8; 60];
        put_le32(&mut b, 0, 2);
        let mut p = 4;
        for (i, &(ino, name)) in entries.iter().enumerate() {
            let rec = if i + 1 == entries.len() {
                60 - p
            } else {
                (8 + name.len() + 3) & !3
            };
            put_le32(&mut b, p, ino);
            put_le16(&mut b, p + 4, rec as u16);
            b[p + 6] = name.len() as u8;
            b[p + 7] = FT_REG;
            b[p + 8..p + 8 + name.len()].copy_from_slice(name.as_bytes());
            p += rec;
        }
        b
    };
    img.write_inode(
        12,
        MODE_DIR,
        60,
        2,
        0,
        FL_INLINE_DATA,
        &inline_dir(&[(30, "keep.txt"), (31, "photo.jpg")]),
    );
    img.file(30, 0, b"keep me");
    let content = pattern(1500, 6);
    let b31 = img.file(31, 0, &content);
    let (t_dir, t_file) = (img.itable_block_of(12), img.itable_block_of(31));
    let (alive_dir, alive_file) = (img.block(t_dir), img.block(t_file));
    // rm: the name is wiped from the inode, the file's inode loses its map.
    img.write_inode(
        12,
        MODE_DIR,
        60,
        2,
        0,
        FL_INLINE_DATA,
        &inline_dir(&[(30, "keep.txt")]),
    );
    img.delete_clear_map(31, b31..b31 + 2);
    img.add_journal(0, &[(8, vec![(t_dir, alive_dir), (t_file, alive_file)])], 0);

    let (entries, _) = img.scan(false, false);
    let e = find(&entries, "docs/photo.jpg");
    assert_eq!(e.health, FileHealth::Intact);
    assert_eq!(img.content(e), content);
    assert!(!has(&entries, "docs/keep.txt"));
}

// ---------------------------------------------------- backup superblocks

/// 1 KiB blocks with the real mke2fs group size (8192 blocks = 8 MiB), four
/// groups so that groups 1 and 3 both keep a superblock copy.
fn backup_opts() -> Opts {
    let mut o = Opts::new(1024);
    o.bpg = 8192;
    o.groups = 4;
    o.backups = true;
    o
}

/// A volume with existing files in two groups, a deleted file whose name and
/// map survive, and one that only the journal remembers. Backups are written.
fn backup_img(csum: bool) -> Img {
    let bs = 1024;
    let mut img = Img::new(backup_opts());
    img.dir(
        2,
        0,
        &[
            (2, ".", FT_DIR),
            (2, "..", FT_DIR),
            (12, "docs", FT_DIR),
            (13, "hello.txt", FT_REG),
            (IPG + 3, "far.txt", FT_REG),
        ],
    );
    let docs = img.dir(
        12,
        0,
        &[
            (12, ".", FT_DIR),
            (2, "..", FT_DIR),
            (30, "gone.txt", FT_REG),
            (31, "photo.jpg", FT_REG),
        ],
    );
    img.file(13, 0, b"Hello ext4!");
    img.file(IPG + 3, 1, b"second group");
    let gone = pattern(3 * bs + 17, 1);
    let b30 = img.file(30, 0, &gone);
    let mut photo = vec![0xFF, 0xD8, 0xFF, 0xE0];
    photo.extend(pattern(2 * bs, 4));
    let b31 = img.file(31, 0, &photo);
    let table = img.itable_block_of(31);
    let alive = img.block(table);
    img.delete_clear_map(31, b31..b31 + 3);
    let wiped = img.block(table);
    img.unlink_entry(docs, "photo.jpg");
    img.unlink_entry(docs, "gone.txt");
    img.delete_keep_map(30, b30..b30 + 4);
    img.add_journal(
        0,
        &[(5, vec![(table, alive)]), (6, vec![(table, wiped)])],
        0,
    );
    if csum {
        img.enable_metadata_csum();
    }
    img.write_backups();
    img
}

type Listing = Vec<(String, String, u64, String)>;

fn scan_bytes(d: &[u8], existing: bool) -> (Listing, Vec<String>) {
    let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(d.to_vec()));
    let (entries, warnings) = crate::core::scan_filesystem(
        &dev,
        FileSystemKind::Ext4,
        existing,
        true,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .expect("ext4 has a scanner")
    .expect("scan succeeds");
    let mut list: Listing = entries
        .iter()
        .map(|e| {
            (
                e.rel_path.clone(),
                format!("{:?}", e.health),
                e.size,
                format!("{:?}", e.source),
            )
        })
        .collect();
    list.sort();
    (list, warnings)
}

fn used_backup(warnings: &[String], group: u32) -> bool {
    warnings.iter().any(|w| {
        w.ends_with(&format!("using backup from group {group}")) && w.starts_with("Primary ")
    })
}

#[test]
fn checksums_match_known_values() {
    // The standard CRC-32C check value (the ext4 form skips the final inversion).
    assert_eq!(!crc32c_raw(!0, b"123456789"), 0xE306_9283);
    // CRC-16/MODBUS, the checksum of `uninit_bg` descriptors.
    assert_eq!(crc16(0xFFFF, b"123456789"), 0x4B37);
}

#[test]
fn wiped_primary_superblock_is_replaced_by_a_backup() {
    for csum in [false, true] {
        let img = backup_img(csum);
        let (want, quiet) = scan_bytes(&img.d, true);
        assert!(
            quiet.iter().all(|w| !w.starts_with("Primary ")),
            "{quiet:?}"
        );
        // Existing and deleted files all show up on the intact volume.
        for p in ["hello.txt", "far.txt", "docs/gone.txt", "docs/photo.jpg"] {
            assert!(want.iter().any(|e| e.0 == p), "{p} in {want:?}");
        }

        let mut d = img.d.clone();
        d[1024..2048].fill(0);
        assert_eq!(
            detect_filesystem(&MemDev(d.clone())),
            FileSystemKind::Ext4,
            "a backup superblock identifies the volume"
        );
        let (got, warnings) = scan_bytes(&d, true);
        assert_eq!(got, want, "csum={csum}");
        assert!(used_backup(&warnings, 1), "{warnings:?}");
        assert!(warnings
            .iter()
            .any(|w| w == "Primary superblock damaged; using backup from group 1"));
        // The content of the journal-recovered file is readable too.
        let dev: Arc<dyn BlockDevice> = Arc::new(MemDev(d.clone()));
        let (entries, _) = crate::core::scan_filesystem(
            &dev,
            FileSystemKind::Ext4,
            false,
            false,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap()
        .unwrap();
        let photo = find(&entries, "docs/photo.jpg");
        assert_eq!(photo.health, FileHealth::Intact);
        assert_eq!(photo.source, EntrySource::Ext4Journal(31));
        assert_eq!(
            read_entry_bytes(&MemDev(d.clone()), photo, usize::MAX)
                .unwrap()
                .len(),
            2 * 1024 + 4
        );

        // The free-space map comes out the same.
        assert_eq!(
            volume_allocation(&MemDev(d)),
            volume_allocation(&MemDev(img.d.clone()))
        );
    }
}

#[test]
fn a_garbled_primary_superblock_falls_back_too() {
    let img = backup_img(true);
    let (want, _) = scan_bytes(&img.d, true);
    // Checksum no longer matches (the geometry still looks fine).
    let mut d = img.d.clone();
    d[1024 + 0x30] ^= 0x55;
    let (got, warnings) = scan_bytes(&d, true);
    assert_eq!(got, want);
    assert!(used_backup(&warnings, 1), "{warnings:?}");
    // Without metadata_csum a half-overwritten superblock: the geometry is junk.
    let img = backup_img(false);
    let mut d = img.d.clone();
    d[1024 + 0x20..1024 + 0x30].fill(0xEE);
    let (got, warnings) = scan_bytes(&d, true);
    assert_eq!(got, want);
    assert!(used_backup(&warnings, 1), "{warnings:?}");
}

#[test]
fn damaged_primary_descriptors_fall_back_to_the_backup_table() {
    for csum in [false, true] {
        let img = backup_img(csum);
        let (want, _) = scan_bytes(&img.d, true);
        let gdt = img.blk(img.first_data + 1);

        // Zeroed table.
        let mut d = img.d.clone();
        d[gdt..gdt + 1024].fill(0);
        let (got, warnings) = scan_bytes(&d, true);
        assert_eq!(got, want, "zeroed table, csum={csum}");
        assert!(
            warnings
                .iter()
                .any(|w| w == "Primary group descriptors damaged; using backup from group 1"),
            "{warnings:?}"
        );

        // Pointers that still point inside the volume, but out of line with
        // the checksum (only visible with metadata_csum).
        if csum {
            let mut d = img.d.clone();
            let at = gdt + 32; // group 1
            let ib = le32(&d, at + 4);
            put_le32(&mut d, at + 4, ib + 1);
            let (got, warnings) = scan_bytes(&d, true);
            assert_eq!(got, want);
            assert!(used_backup(&warnings, 1), "{warnings:?}");
        }

        // Superblock and table both gone, and the first backup's table too:
        // the next backup (group 3) is used.
        let mut d = img.d.clone();
        d[1024..2048].fill(0);
        d[gdt..gdt + 1024].fill(0);
        let g1_table = img.blk(img.first(1) + 1);
        d[g1_table..g1_table + 1024].fill(0xFF);
        let (got, warnings) = scan_bytes(&d, true);
        assert_eq!(got, want, "second backup, csum={csum}");
        assert!(used_backup(&warnings, 3), "{warnings:?}");
    }
}

#[test]
fn an_intact_volume_does_not_touch_its_backups() {
    let img = backup_img(true);
    // Trash every backup: the primary is fine, so nothing is said.
    let mut d = img.d.clone();
    for g in [1u32, 3] {
        let at = img.blk(img.first(g));
        d[at..at + 2048].fill(0x5A);
    }
    let (_, warnings) = scan_bytes(&d, true);
    assert!(warnings.iter().all(|w| !w.starts_with("Primary ")));
    // A bad primary with no backup left is what it was before: an error or
    // whatever the primary gives.
    d[1024..2048].fill(0);
    assert_eq!(
        detect_filesystem(&MemDev(d.clone())),
        FileSystemKind::Unknown
    );
    assert!(Fs::open(&MemDev(d)).is_err());
}

#[test]
fn backups_work_for_other_block_sizes_with_the_primary_geometry() {
    // 4 KiB blocks with small groups (not what mke2fs picks): the damaged
    // primary still says so, which the probing uses.
    let mut o = Opts::new(4096);
    o.groups = 3;
    o.backups = true;
    let mut img = Img::new(o);
    img.dir(
        2,
        0,
        &[
            (2, ".", FT_DIR),
            (2, "..", FT_DIR),
            (13, "hello.txt", FT_REG),
            (IPG + 3, "far.txt", FT_REG),
        ],
    );
    img.file(13, 0, b"Hello ext4!");
    img.file(IPG + 3, 1, b"second group");
    img.write_backups();
    let (want, _) = scan_bytes(&img.d, true);
    let gdt = img.blk(1);
    let mut d = img.d.clone();
    d[gdt..gdt + 4096].fill(0);
    let (got, warnings) = scan_bytes(&d, true);
    assert_eq!(got, want);
    assert!(used_backup(&warnings, 1), "{warnings:?}");
    assert!(want.iter().any(|e| e.0 == "far.txt"));
}

/// Deterministic noise.
fn noise(n: usize, mut x: u64) -> Vec<u8> {
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

#[test]
fn random_data_is_not_taken_for_a_volume_with_backups() {
    // Big enough for the probes of the small block sizes to land inside.
    assert_eq!(
        detect_filesystem(&MemDev(noise(48 << 20, 0x1234_5678_9ABC_DEF1))),
        FileSystemKind::Unknown
    );
    assert_eq!(
        detect_filesystem(&MemDev(vec![0u8; 48 << 20])),
        FileSystemKind::Unknown
    );
    assert!(!has_backup_superblock(&MemDev(noise(
        48 << 20,
        0x0F0F_1234_5678_9ABD
    ))));

    // The magic where a backup would be, but nothing else that fits.
    let mut d = vec![0u8; 48 << 20];
    d[8 << 20..(8 << 20) + 1024].copy_from_slice(&noise(1024, 99));
    let at = (8 << 20) + 56;
    d[at] = 0x53;
    d[at + 1] = 0xEF;
    assert_eq!(detect_filesystem(&MemDev(d)), FileSystemKind::Unknown);

    // A real backup, but the volume starts with a partition table / boot
    // signature: a disk, not this volume.
    let img = backup_img(false);
    let mut d = img.d.clone();
    d[1024..2048].fill(0);
    d[510] = 0x55;
    d[511] = 0xAA;
    assert_eq!(detect_filesystem(&MemDev(d)), FileSystemKind::Unknown);

    // A backup that belongs to another group number is not one.
    let mut d = img.d.clone();
    d[1024..2048].fill(0);
    let at = img.blk(img.first(1)) + 0x5A;
    d[at] = 2;
    let at3 = img.blk(img.first(3)) + 0x5A;
    d[at3] = 2;
    assert_eq!(detect_filesystem(&MemDev(d)), FileSystemKind::Unknown);
}
