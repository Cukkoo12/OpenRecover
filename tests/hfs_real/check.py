"""Compares a recovery folder with the files the generator wrote.

    python3 check.py <expected_dir> <recovered_dir>

Prints "<matched> <total> <wrong>": files back with the same content, files
expected, and files back with other content than expected.
"""
import hashlib
import os
import sys
import unicodedata

want_dir, got_dir = sys.argv[1], sys.argv[2]


def tree(root):
    out = {}
    for d, _, names in os.walk(root):
        for n in names:
            p = os.path.join(d, n)
            rel = unicodedata.normalize("NFC", os.path.relpath(p, root).replace(os.sep, "/"))
            out[rel] = hashlib.sha256(open(p, "rb").read()).hexdigest()
    return out


want, got = tree(want_dir), tree(got_dir)
matched = wrong = 0
for rel, h in want.items():
    hits = [g for g in got if g == rel or g.endswith("/" + rel)]
    if any(got[g] == h for g in hits):
        matched += 1
    else:
        print("missing:" if not hits else "different:", rel, file=sys.stderr)
        wrong += bool(hits)
print(matched, len(want), wrong)
