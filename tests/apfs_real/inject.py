"""Puts two deleted files into a copy of an APFS image, as APFS leaves them.

    python3 inject.py <in.img> <out.img> <expected_dir> [reuse]

APFS writes a changed tree node to a new block and only frees the old one. So
a deleted file survives:
  1. in an older checkpoint: the volume as of an older transaction still
     points (through its object map) to a tree node that holds the file;
  2. in an old tree node nothing points to any more, left in free space.

Case 1 adds "eski.txt" to a_directory in the volume state of the checkpoint
before the newest one: a copy of its root node with the file's records, and a
copy of that state's object map pointing to it. Case 2 writes a lone leaf
node with "silinen.txt" in the root folder. The newest state is not touched:
it never had either file. The data of both files goes into free blocks.

Made for the dfVFS test image apfs.raw (log2timeline/dfvfs, test_data); any
small single-volume container with free blocks at its end should do.
Writes <expected_dir>/deleted/<path> with the deleted files' content.
With "reuse", silinen.txt's extent points at the block of a live file
instead, as if that file had been written over it since.
"""
import os
import struct
import sys

src, dst, expected = sys.argv[1:4]
reuse = sys.argv[4:] == ["reuse"]
d = bytearray(open(src, "rb").read())
u16 = lambda b, o: struct.unpack_from("<H", b, o)[0]
u32 = lambda b, o: struct.unpack_from("<I", b, o)[0]
u64 = lambda b, o: struct.unpack_from("<Q", b, o)[0]
BS = u32(d, 36)


def fletcher(b):
    s1 = s2 = 0
    m = 0xFFFFFFFF
    for (w,) in struct.iter_unpack("<I", bytes(b[8:])):
        s1 = (s1 + w) % m
        s2 = (s2 + s1) % m
    c1 = m - ((s1 + s2) % m)
    c2 = m - ((s1 + c1) % m)
    return (c2 << 32) | c1


def blk(n):
    return bytearray(d[n * BS:(n + 1) * BS])


def put(n, b):
    struct.pack_into("<Q", b, 0, fletcher(b))
    d[n * BS:(n + 1) * BS] = b


def kvs(b):
    flags, level, n = u16(b, 32), u16(b, 34), u32(b, 36)
    toff, tlen = u16(b, 40), u16(b, 42)
    ks = 56 + toff + tlen
    ve = BS - (40 if flags & 1 else 0)
    out = []
    for i in range(n):
        if flags & 4:
            k, v = struct.unpack_from("<HH", b, 56 + toff + 4 * i)
            kl = vl = 16
            if level:
                vl = 8
        else:
            k, kl, v, vl = struct.unpack_from("<HHHH", b, 56 + toff + 8 * i)
        out.append((bytes(b[ks + k:ks + k + kl]), bytes(b[ve - v:ve - v + vl])))
    return flags, level, out


def omap_get(tree, oid, xid):
    b = blk(tree)
    while True:
        flags, level, entries = kvs(b)
        best = None
        for k, v in entries:
            if struct.unpack("<QQ", k) <= (oid, xid):
                best = (k, v)
        if best is None:
            return None
        if level == 0:
            return u64(best[1], 8) if u64(best[0], 0) == oid else None
        b = blk(u64(best[1], 0))


# ---------------------------------------------------------------- checkpoints

desc_base, desc_n = u64(d, 112), u32(d, 104)
sbs = sorted((u64(blk(desc_base + i), 16), desc_base + i) for i in range(desc_n)
             if u32(blk(desc_base + i), 24) & 0xFFFF == 1 and blk(desc_base + i)[32:36] == b"NXSB")
(old_xid, old_nx), (new_xid, new_nx) = sbs[-2], sbs[-1]
nx_old = blk(old_nx)
fs_oid = u64(nx_old, 184)
cont_tree = u64(blk(u64(nx_old, 160)), 48)
vsb_at = omap_get(cont_tree, fs_oid, old_xid)
vsb = blk(vsb_at)
assert vsb[32:36] == b"APSB"
vomap_at = u64(vsb, 128)
vtree_at = u64(blk(vomap_at), 48)
root_oid = u64(vsb, 136)
root_at = omap_get(vtree_at, root_oid, old_xid)
root = blk(root_at)
# The newest volume superblock must be another block, so the change below
# only reaches the older state.
new_cont_tree = u64(blk(u64(blk(new_nx), 160)), 48)
assert omap_get(new_cont_tree, fs_oid, new_xid) != vsb_at, "pick an image with more checkpoints"

# Free blocks at the end of the container (all zero there).
free = [n for n in range(len(d) // BS - 1, 0, -1) if not any(d[n * BS:(n + 1) * BS])][:8]
assert len(free) == 8
F_NODE, F_OMAP, F_TREE, F_DATA1, F_ORPHAN = free[:5]
F_DATA2 = free[7]  # with free[6] after it: two blocks in a row

# ---------------------------------------------------------------- records


def inode(ino, parent, name, size, mtime_ns):
    v = struct.pack("<QQQQQQQiIIIIIHHQ", parent, ino, mtime_ns, mtime_ns, mtime_ns, mtime_ns,
                    0, 1, 0, 0, 0, 501, 20, 0o100644, 0, 0)
    nm = name.encode() + b"\0"
    ds = struct.pack("<QQQQQ", size, (size + BS - 1) // BS * BS, 0, size, 0)
    pad = lambda b: b + bytes(-len(b) % 8)
    data = pad(nm) + pad(ds)
    xf = struct.pack("<HH", 2, len(data)) + struct.pack("<BBH", 4, 2, len(nm)) + struct.pack("<BBH", 8, 0x20, len(ds))
    return struct.pack("<Q", ino | 3 << 60), v + xf + data


def drec(parent, name, ino):
    nm = name.encode() + b"\0"
    k = struct.pack("<QI", parent | 9 << 60, len(nm) | 0x12345 << 10) + nm
    return k, struct.pack("<QQH", ino, 0, 8)


def dstream(ino):
    return struct.pack("<Q", ino | 6 << 60), struct.pack("<I", 1)


def extent(ino, phys, length):
    return struct.pack("<QQ", ino | 8 << 60, 0), struct.pack("<QQQ", length, phys, 0)


def sort_key(kv):
    k = kv[0]
    head = u64(k, 0)
    return (head & ((1 << 60) - 1), head >> 60, k[8:])


def leaf(entries, oid, xid, root_info=None):
    """A leaf node of a file system tree, `root_info` (btree_info) for a root."""
    b = bytearray(BS)
    flags = 2 | (1 if root_info else 0)
    entries = sorted(entries, key=sort_key)
    tlen = 8 * len(entries)
    ks = 56 + tlen
    ve = BS - (40 if root_info else 0)
    kpos, vpos = 0, 0
    for i, (k, v) in enumerate(entries):
        vpos += len(v)
        struct.pack_into("<HHHH", b, 56 + 8 * i, kpos, len(k), vpos, len(v))
        b[ks + kpos:ks + kpos + len(k)] = k
        b[ve - vpos:ve - vpos + len(v)] = v
        kpos += len(k)
    assert ks + kpos <= ve - vpos, "node full"
    struct.pack_into("<QQII", b, 8, oid, xid, 0x2 if root_info else 0x3, 0xE)
    struct.pack_into("<HHIHHHHHHHH", b, 32, flags, 0, len(entries), 0, tlen,
                     kpos, (ve - vpos) - (ks + kpos), 0xFFFF, 0, 0xFFFF, 0)
    if root_info:
        b[BS - 40:] = root_info
    return b


def content(seed, n):
    x = seed
    out = bytearray()
    while len(out) < n:
        x = (x * 6364136223846793005 + 1442695040888963407) % (1 << 64)
        out += struct.pack("<Q", x)
    return bytes(out[:n])


# ---------------------------------------------------------------- case 1: older checkpoint

_, _, live = kvs(root)
# a_directory: the folder whose name record is in the root folder
a_dir = next(u64(v, 0) for k, v in live if u64(k, 0) >> 60 == 9 and k[12:].startswith(b"a_directory"))
ino1 = 100
data1 = content(1, 3000)
added = [inode(ino1, a_dir, "eski.txt", len(data1), 1_600_000_000 * 10**9),
         drec(a_dir, "eski.txt", ino1), dstream(ino1), extent(ino1, F_DATA1, BS)]
put(F_NODE, leaf(live + added, root_oid, old_xid, bytes(root[BS - 40:])))
d[F_DATA1 * BS:F_DATA1 * BS + len(data1)] = data1

tree = blk(vtree_at)
flags, level, ents = kvs(tree)
assert level == 0 and flags & 4, "the object map should be one leaf"
toff, tlen = u16(tree, 40), u16(tree, 42)
ks = 56 + toff + tlen
ve = BS - (40 if flags & 1 else 0)
for i in range(len(ents)):
    k, v = struct.unpack_from("<HH", tree, 56 + toff + 4 * i)
    oid, xid = struct.unpack_from("<QQ", tree, ks + k)
    if oid == root_oid and xid <= old_xid:
        struct.pack_into("<Q", tree, ve - v + 8, F_NODE)
struct.pack_into("<Q", tree, 8, F_TREE)  # a physical object's id is its block
put(F_TREE, tree)
om = blk(vomap_at)
struct.pack_into("<Q", om, 8, F_OMAP)
struct.pack_into("<Q", om, 48, F_TREE)
put(F_OMAP, om)
struct.pack_into("<Q", vsb, 128, F_OMAP)
put(vsb_at, vsb)

# ---------------------------------------------------------------- case 2: lone old node

ino2 = 101
data2 = content(2, 5000)
phys2 = F_DATA2
if reuse:  # the first data block of a live file
    phys2 = next(u64(v, 8) for k, v in live if u64(k, 0) >> 60 == 8)
lone = [inode(ino2, 2, "silinen.txt", len(data2), 1_650_000_000 * 10**9),
        drec(2, "silinen.txt", ino2), dstream(ino2), extent(ino2, phys2, 2 * BS)]
put(F_ORPHAN, leaf(lone, 0x5000, old_xid))
assert free[6] == F_DATA2 + 1
d[F_DATA2 * BS:F_DATA2 * BS + len(data2)] = data2

open(dst, "wb").write(d)
os.makedirs(os.path.join(expected, "deleted/a_directory"), exist_ok=True)
open(os.path.join(expected, "deleted/a_directory/eski.txt"), "wb").write(data1)
open(os.path.join(expected, "deleted/silinen.txt"), "wb").write(data2)
print("older checkpoint xid", old_xid, "node at", F_NODE, "; lone node at", F_ORPHAN)
