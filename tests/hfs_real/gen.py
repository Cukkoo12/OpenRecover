"""Builds an HFS+ (HFSX, journaled) test image the way macOS leaves it after
files are deleted, starting from a volume made by mkfs.hfsplus.

    python3 gen.py <empty.img> <out_dir> [nojournal] [reuse]

Writes into <out_dir>:
  live/      the files still on the volume (path below the volume root)
  deleted/   the files deleted, with their full paths
  <empty.img> is changed in place: files and folders added, some deleted.

Deleting works like macOS: the catalog records are taken out of their node by
moving the later records down, which leaves the old end of the node in the
node's free space; the file's blocks are freed. Before that, the catalog
leaf nodes are written into the journal's buffer, as a journal transaction
holding them would leave them. The journal header stays empty (clean volume).

fsck.hfsplus must call the result OK: it checks the B-tree, counts and bitmap.
Options: "nojournal" leaves the journal buffer empty; "reuse" then writes
other data over one deleted photo and marks its blocks in use (as a new file
would; fsck then reports those blocks as leaked).
"""
import hashlib
import os
import random
import struct
import sys
import unicodedata

img_path, out = sys.argv[1], sys.argv[2]
opts = set(sys.argv[3:])
img = bytearray(open(img_path, "rb").read())
rnd = random.Random(7)

be16 = lambda b, o: struct.unpack_from(">H", b, o)[0]
be32 = lambda b, o: struct.unpack_from(">I", b, o)[0]
be64 = lambda b, o: struct.unpack_from(">Q", b, o)[0]

VH = 1024
assert img[VH:VH + 2] == b"HX", "make it with mkfs.hfsplus -J -s"
BS = be32(img, VH + 40)
TOTAL = be32(img, VH + 44)
HFS_EPOCH = 2082844800
NOW = 1_760_000_000 + HFS_EPOCH


def fork(i):
    o = VH + 112 + 80 * i
    return be64(img, o), [struct.unpack_from(">II", img, o + 16 + 8 * k) for k in range(8)]


_, alloc_ext = fork(0)
cat_size, cat_ext = fork(2)
assert len([e for e in cat_ext if e[1]]) == 1
CAT0 = cat_ext[0][0] * BS
NODE = be16(img, CAT0 + 14 + 18)
NODES = be32(img, CAT0 + 14 + 22)
ALLOC0 = alloc_ext[0][0] * BS
jib = be32(img, VH + 12)
J_OFF = be64(img, jib * BS + 36)
J_SIZE = be64(img, jib * BS + 44)


def node_at(n):
    return CAT0 + n * NODE


def used(b):
    return img[ALLOC0 + b // 8] & (0x80 >> (b % 8))


def set_used(b, on):
    if on:
        img[ALLOC0 + b // 8] |= 0x80 >> (b % 8)
    else:
        img[ALLOC0 + b // 8] &= ~(0x80 >> (b % 8)) & 0xFF


# ------------------------------------------------------------ records


def key(parent, name):
    u = name.encode("utf-16-be")
    return struct.pack(">HIH", 6 + len(u), parent, len(u) // 2) + u


def sort_key(parent, name):
    """HFSX order: parent, then the name's UTF-16 units compared as numbers."""
    u = name.encode("utf-16-be")
    return (parent, struct.unpack(">%dH" % (len(u) // 2), u))


def perms(mode):
    return struct.pack(">IIBBHI", 501, 20, 0, 0, mode, 0)


def folder_rec(cnid, valence):
    return (struct.pack(">hHII", 1, 0, valence, cnid) + struct.pack(">5I", NOW, NOW, NOW, NOW, 0)
            + perms(0o40755) + bytes(16) + bytes(16) + struct.pack(">II", 0, 0))


def fork_data(size, runs):
    total = sum(n for _, n in runs)
    ext = b"".join(struct.pack(">II", s, n) for s, n in runs) + bytes(8 * (8 - len(runs)))
    return struct.pack(">QII", size, 0, total) + ext


def file_rec(cnid, size, runs, mtime):
    return (struct.pack(">hHII", 2, 2, 0, cnid) + struct.pack(">5I", mtime, mtime, mtime, mtime, 0)
            + perms(0o100644) + bytes(16) + bytes(16) + struct.pack(">II", 0, 0)
            + fork_data(size, runs) + fork_data(0, []))


def thread_rec(kind, parent, name):
    u = name.encode("utf-16-be")
    return struct.pack(">hhIH", kind, 0, parent, len(u) // 2) + u


# ------------------------------------------------------------ read the tree


def node_records(raw):
    n = be16(raw, 10)
    offs = [be16(raw, NODE - 2 * (i + 1)) for i in range(n + 1)]
    return [bytes(raw[offs[i]:offs[i + 1]]) for i in range(n)]


def parse_key(rec):
    kl = be16(rec, 0)
    parent = be32(rec, 2)
    nl = be16(rec, 6)
    return parent, rec[8:8 + 2 * nl].decode("utf-16-be"), rec[2 + kl:]


records = {}  # sort key -> (key bytes, data bytes)
first_leaf = be32(img, CAT0 + 14 + 10)
n = first_leaf
while n:
    raw = img[node_at(n):node_at(n) + NODE]
    for r in node_records(raw):
        p, name, body = parse_key(r)
        records[sort_key(p, name)] = (key(p, name), body)
    n = be32(raw, 0)
next_cnid = be32(img, VH + 64)
base_files, base_dirs = be32(img, VH + 32), be32(img, VH + 36)
root_valence = 0
for sk, (k, body) in records.items():
    if sk[0] == 2 and be16(body, 0) in (1, 2):
        root_valence += 1

# ------------------------------------------------------------ the test tree

turkish = unicodedata.normalize("NFD", "Belgeler/Gizli Ödev çalışması")
tree = {
    "DCIM": None, "DCIM/100APPLE": None, "Belgeler": None, turkish: None,
    "Deep": None, "Deep/a": None, "Deep/a/b": None, "Deep/a/b/c": None, "Tasinacak": None,
}
files = {}
for i in range(1, 15):
    files["DCIM/100APPLE/IMG_%04d.JPG" % i] = 3000 + 41 * i * i
for i in range(1, 7):
    files["Belgeler/rapor_%d.txt" % i] = 100 + 300 * i
for i in range(1, 4):
    files["%s/not_%d.txt" % (turkish, i)] = 5000 * i
files["Deep/a/b/c/derin.bin"] = 40_000
files["Deep/kok.bin"] = 9000
files["parca.bin"] = 70_000  # written in three pieces
files["bos.txt"] = 0
for i in range(1, 6):
    files["Tasinacak/eski_%d.dat" % i] = 2000 * i
deleted = [
    "DCIM/100APPLE/IMG_0003.JPG",  # a middle record
    "DCIM/100APPLE/IMG_0014.JPG",  # the folder's last file
    "Belgeler/rapor_1.txt",
    "parca.bin",
    "Deep/a/b/c/derin.bin",
] + ["Tasinacak/eski_%d.dat" % i for i in range(1, 6)]
deleted_folders = ["Tasinacak"]

cnid_of = {"": 2}
for d in sorted(tree):
    cnid_of[d] = next_cnid
    next_cnid += 1


def content(path, size):
    h = hashlib.sha256(path.encode()).digest()
    r = random.Random(h)
    return bytes(r.getrandbits(8) for _ in range(size))


def free_runs(nblocks, pieces):
    """Blocks for a file: in `pieces` runs with used gaps between them."""
    runs, b, left = [], 1, nblocks
    per = [nblocks // pieces + (1 if i < nblocks % pieces else 0) for i in range(pieces)]
    for want in per:
        if not want:
            continue
        while True:
            while used(b):
                b += 1
            if all(not used(b + k) for k in range(want)):
                break
            b += 1
        runs.append((b, want))
        for k in range(want):
            set_used(b + k, True)
        b += want
        if pieces > 1:  # a used gap, as another file would leave
            set_used(b, True)
            gaps.append(b)
            b += 1
        left -= want
    return runs


gaps = []
for path in sorted(files):
    parent = path.rsplit("/", 1)[0] if "/" in path else ""
    name = path.rsplit("/", 1)[-1]
    size = files[path]
    data = content(path, size)
    nblocks = (size + BS - 1) // BS
    runs = free_runs(nblocks, 3 if path == "parca.bin" else 1) if nblocks else []
    pos = 0
    for s, cnt in runs:
        chunk = data[pos:pos + cnt * BS]
        img[s * BS:s * BS + len(chunk)] = chunk
        pos += cnt * BS
    cnid = next_cnid
    next_cnid += 1
    cnid_of[path] = cnid
    mtime = NOW - 86400 * (len(path) % 30)
    records[sort_key(cnid_of[parent], name)] = (key(cnid_of[parent], name), file_rec(cnid, size, runs, mtime))
    records[sort_key(cnid, "")] = (key(cnid, ""), thread_rec(4, cnid_of[parent], name))
    files[path] = (size, runs, data)

valence = {}
for p in list(tree) + list(files):
    parent = p.rsplit("/", 1)[0] if "/" in p else ""
    valence[parent] = valence.get(parent, 0) + 1
for d in sorted(tree):
    parent = d.rsplit("/", 1)[0] if "/" in d else ""
    name = d.rsplit("/", 1)[-1]
    records[sort_key(cnid_of[parent], name)] = (key(cnid_of[parent], name), folder_rec(cnid_of[d], valence.get(d, 0)))
    records[sort_key(cnid_of[d], "")] = (key(cnid_of[d], ""), thread_rec(3, cnid_of[parent], name))

# ------------------------------------------------------------ build the tree

LEAF_FILL = NODE * 2 // 3  # leave room, as a tree that grew by splits does


def build():
    """Leaf nodes in key order, then one index node over them (root)."""
    items = [records[k] for k in sorted(records)]
    leaves, cur, size = [], [], 14
    for k, body in items:
        rec = k + body
        if cur and size + len(rec) + 2 * (len(cur) + 2) > LEAF_FILL:
            leaves.append(cur)
            cur, size = [], 14
        cur.append(rec)
        size += len(rec)
    leaves.append(cur)
    return leaves


def pack(kind, height, recs, flink=0, blink=0):
    raw = bytearray(NODE)
    struct.pack_into(">IIbBHH", raw, 0, flink, blink, kind, height, len(recs), 0)
    o = 14
    offs = []
    for r in recs:
        offs.append(o)
        raw[o:o + len(r)] = r
        o += len(r)
    offs.append(o)
    for i, v in enumerate(offs):
        struct.pack_into(">H", raw, NODE - 2 * (i + 1), v)
    assert o <= NODE - 2 * len(offs)
    return raw


# the root folder record (keyed by parent 1 and the volume name) gets the new items
for sk, (k, body) in list(records.items()):
    if sk[0] == 1 and be16(body, 0) == 1:
        body = bytearray(body)
        struct.pack_into(">I", body, 4, be32(body, 4) + valence.get("", 0))
        records[sk] = (k, bytes(body))

leaves = build()
assert len(leaves) >= 3, "want a tree with an index node"
first, nleaf = 2, len(leaves)  # node 1 is the index root, leaves follow
for i, recs in enumerate(leaves):
    n = first + i
    flink = n + 1 if i + 1 < nleaf else 0
    blink = n - 1 if i else 0
    img[node_at(n):node_at(n) + NODE] = pack(-1, 1, recs, flink, blink)


def index_rec(leaf_recs, child):
    kl = be16(leaf_recs[0], 0)
    return leaf_recs[0][:2 + kl] + struct.pack(">I", child)


def write_index():
    recs = [index_rec(node_records(img[node_at(first + i):node_at(first + i) + NODE]), first + i)
            for i in range(nleaf)]
    img[node_at(1):node_at(1) + NODE] = pack(0, 2, recs)


write_index()
leaf_count = len(records)


def write_header(free_nodes_used):
    h = CAT0 + 14
    struct.pack_into(">HIIII", img, h, 2, 1, leaf_count, first, first + nleaf - 1)
    struct.pack_into(">I", img, h + 26, NODES - free_nodes_used)
    # node bitmap (map record, record 2 of the header node)
    hdr = img[CAT0:CAT0 + NODE]
    m0, m1 = be16(hdr, NODE - 6), be16(hdr, NODE - 8)
    img[CAT0 + m0:CAT0 + m1] = bytes(m1 - m0)
    for k in range(free_nodes_used):
        img[CAT0 + m0 + k // 8] |= 0x80 >> (k % 8)


write_header(1 + 1 + nleaf)

# ------------------------------------------------------------ before deleting: journal copies

j_buf = J_OFF + 4096  # after the journal header
for i in range(nleaf if "nojournal" not in opts else 0):
    a = node_at(first + i)
    img[j_buf + i * NODE:j_buf + (i + 1) * NODE] = img[a:a + NODE]
assert (nleaf + 1) * NODE < J_SIZE

# ------------------------------------------------------------ delete


def find_leaf(sk):
    for i in range(nleaf):
        a = node_at(first + i)
        recs = node_records(img[a:a + NODE])
        for j, r in enumerate(recs):
            p, name, _ = parse_key(r)
            if sort_key(p, name) == sk:
                return a, j
    raise KeyError(sk)


def delete_record(sk):
    global leaf_count
    a, j = find_leaf(sk)
    raw = img[a:a + NODE]
    n = be16(raw, 10)
    assert n > 1, "would empty a node"
    offs = [be16(raw, NODE - 2 * (i + 1)) for i in range(n + 1)]
    start, end = offs[j], offs[j + 1]
    gone = end - start
    # move the later records down; the old end stays behind as free space
    raw[start:offs[n] - gone] = raw[end:offs[n]]
    new = offs[:j] + [o - gone for o in offs[j + 1:]]
    for i, v in enumerate(new):
        struct.pack_into(">H", raw, NODE - 2 * (i + 1), v)
    struct.pack_into(">H", raw, NODE - 2 * (len(new) + 1), 0)  # the old last offset slot
    struct.pack_into(">H", raw, 10, n - 1)
    img[a:a + NODE] = raw
    leaf_count -= 1
    if j == 0:
        write_index()


def change_valence(folder_path, by):
    parent = folder_path.rsplit("/", 1)[0] if "/" in folder_path else ""
    name = folder_path.rsplit("/", 1)[-1]
    if folder_path == "":
        # the root folder's record is keyed by parent 1 and the volume name
        for i in range(nleaf):
            a = node_at(first + i)
            recs = node_records(img[a:a + NODE])
            o = 14
            for r in recs:
                p, nm, body = parse_key(r)
                if p == 1 and be16(body, 0) == 1:
                    kl = be16(r, 0)
                    at = a + o + 2 + kl + 4
                    struct.pack_into(">I", img, at, be32(img, at) + by)
                    return
                o += len(r)
        raise KeyError("root")
    a, j = find_leaf(sort_key(cnid_of[parent], name))
    raw = img[a:a + NODE]
    off = be16(raw, NODE - 2 * (j + 1))
    kl = be16(raw, off)
    at = a + off + 2 + kl + 4
    struct.pack_into(">I", img, at, be32(img, at) + by)


for path in deleted:
    parent = path.rsplit("/", 1)[0] if "/" in path else ""
    name = path.rsplit("/", 1)[-1]
    cnid = cnid_of[path]
    delete_record(sort_key(cnid_of[parent], name))
    delete_record(sort_key(cnid, ""))
    for s, cnt in files[path][1]:
        for k in range(cnt):
            set_used(s + k, False)
    change_valence(parent, -1)
for d in deleted_folders:
    parent = d.rsplit("/", 1)[0] if "/" in d else ""
    name = d.rsplit("/", 1)[-1]
    delete_record(sort_key(cnid_of[parent], name))
    delete_record(sort_key(cnid_of[d], ""))
    change_valence(parent, -1)
write_header(1 + 1 + nleaf)
# the used gaps between parca.bin's pieces belonged to "another file": free them
for b in gaps:
    set_used(b, False)

if "reuse" in opts:
    for s, cnt in files["DCIM/100APPLE/IMG_0003.JPG"][1]:
        for k in range(cnt):
            set_used(s + k, True)
            img[(s + k) * BS:(s + k + 1) * BS] = bytes([0x5A]) * BS

# ------------------------------------------------------------ volume header

live_files = [p for p in files if p not in deleted]
live_dirs = [d for d in tree if d not in deleted_folders]
free = sum(1 for b in range(TOTAL) if not used(b))
for at in (VH, len(img) - 1024):
    struct.pack_into(">II", img, at + 32, base_files + len(live_files), base_dirs + len(live_dirs))
    struct.pack_into(">I", img, at + 48, free)
    struct.pack_into(">I", img, at + 64, next_cnid)
open(img_path, "wb").write(img)

for sub, paths in (("live", live_files), ("deleted", deleted)):
    for p in paths:
        dst = os.path.join(out, sub, unicodedata.normalize("NFC", p))
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        open(dst, "wb").write(files[p][2])
print(len(live_files), "live,", len(deleted), "deleted,", nleaf, "leaf nodes")
