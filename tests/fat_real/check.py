"""Compares a recovery folder with the test tree. The names of folders that sat
in the old root are lost with it, so paths are compared below their first part.
Prints "<matched> <total>"."""
import hashlib
import os
import sys

src, out = sys.argv[1], sys.argv[2]


def digest(p):
    with open(p, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


got = {}
for d, _, names in os.walk(out):
    for n in names:
        p = os.path.join(d, n)
        got[os.path.relpath(p, out).replace(os.sep, "/")] = digest(p)
want = {}
for d, _, names in os.walk(src):
    for n in names:
        p = os.path.join(d, n)
        want[os.path.relpath(p, src).replace(os.sep, "/")] = digest(p)
matched = 0
for rel, h in want.items():
    tail = rel.split("/", 1)[1] if "/" in rel else rel
    if any(g.endswith("/" + tail) and got[g] == h for g in got):
        matched += 1
    else:
        print("missing:", rel, file=sys.stderr)
print(matched, len(want))
