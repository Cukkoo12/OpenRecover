"""Splits a volume image into Linux md RAID 5 members (1.2 superblocks, data at
1 MB), written independently of OpenRecover's own code."""
import struct, sys
src, n, chunk, layout = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
out = sys.argv[5:]
data = open(src, 'rb').read()
rows = -(-len(data) // (chunk * (n - 1)))
data = data.ljust(rows * chunk * (n - 1), b'\0')
disks = [bytearray(rows * chunk) for _ in range(n)]
codes = {'la': 0, 'ra': 1, 'ls': 2, 'rs': 3}
for row in range(rows):
    pd = (n - 1 - row % n) if layout in ('la', 'ls') else row % n
    for d in range(n - 1):
        if layout in ('la', 'ra'):
            disk = d if d < pd else d + 1
        else:
            disk = (pd + 1 + d) % n
        k = row * (n - 1) + d
        disks[disk][row*chunk:(row+1)*chunk] = data[k*chunk:(k+1)*chunk]
    par = bytearray(chunk)
    for i in range(n):
        if i == pd: continue
        seg = disks[i][row*chunk:(row+1)*chunk]
        par = bytearray(a ^ b for a, b in zip(par, seg))
    disks[pd][row*chunk:(row+1)*chunk] = par
for role, (d, path) in enumerate(zip(disks, out)):
    b = bytearray(4096)
    struct.pack_into('<II', b, 0, 0xa92b4efc, 1)
    b[16:32] = bytes(range(16)); b[32:36] = b'nas0'
    struct.pack_into('<iIQII', b, 72, 5, codes[layout], len(d)//512, chunk//512, n)
    struct.pack_into('<QQQ', b, 128, 2048, len(d)//512, 8)
    struct.pack_into('<I', b, 160, role); struct.pack_into('<Q', b, 200, 9); struct.pack_into('<I', b, 220, n)
    for r in range(n): struct.pack_into('<H', b, 256 + r*2, r)
    img = bytearray(1 << 20); img[4096:8192] = b
    open(path, 'wb').write(img + d)
