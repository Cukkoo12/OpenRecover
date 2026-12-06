#!/usr/bin/env python3
"""Helpers for run.sh: build a known file set, delete a subset, check results.

  gen.py populate <mountpoint> <manifest.json>
  gen.py delete   <mountpoint> <manifest.json>
  gen.py check    <manifest.json> <profile-json> <all.csv> <all_dir> <del.csv> <del_dir> <carve_dir|-> <out.json>
  gen.py compare  <reference.csv> <other.csv>   (same status/sizes/names/sha256 in two scan reports?)
"""
import csv
import hashlib
import json
import os
import random
import shutil
import sys

KB = 1024
MB = 1024 * KB


def content(name, size):
    rng = random.Random(name)
    return rng.randbytes(size) if size else b""


def make_jpeg(name):
    try:
        from PIL import Image
        rng = random.Random(name)
        w, h = 320, 240
        img = Image.frombytes("RGB", (w, h), rng.randbytes(w * h * 3))
        import io
        buf = io.BytesIO()
        img.save(buf, "JPEG", quality=85)
        return buf.getvalue()
    except Exception:
        body = random.Random(name).randbytes(90 * KB).replace(b"\xff", b"\xfe")
        return b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00" + body + b"\xff\xd9"


def plan():
    """(path, data, group, delete)"""
    items = []

    def add(path, data, group, delete):
        items.append((path, data, group, delete))

    for i in range(400):
        p = "many/f%04d.txt" % i
        add(p, content(p, 50), "many", i % 2 == 0)
    add("empty_keep.bin", b"", "keep", False)
    add("keep/readme.txt", content("keep/readme.txt", 100), "keep", False)
    add("keep/keep_5k.bin", content("keep/keep_5k.bin", 5 * KB), "keep", False)
    add("keep/keep_300k.bin", content("keep/keep_300k.bin", 300 * KB), "keep", False)
    add("keep/keep_5m.bin", content("keep/keep_5m.bin", 5 * MB), "keep", False)
    add("photos/keep.jpg", make_jpeg("keep.jpg"), "keep", False)
    add("docs/empty_del.bin", b"", "del_empty", True)
    add("docs/notes/small_100.bin", content("small_100", 100), "del", True)
    add("docs/report_5k.bin", content("report_5k", 5 * KB), "del", True)
    add("docs/deep/a/b/c/nested_300k.bin", content("nested_300k", 300 * KB), "del", True)
    add("data/big_5m.bin", content("big_5m", 5 * MB), "del", True)
    add("data/huge_40m.bin", content("huge_40m", 40 * MB), "del", True)
    add("photos/2020/photo.jpg", make_jpeg("photo.jpg"), "del_photo", True)
    add("Ünïcode dir/файл имя.txt", content("unicode", 3000), "del", True)
    longname = "long_" + "x" * 200 + ".dat"
    add(longname, content("longname", 700), "del", True)
    add("tmp_folder/a.bin", content("tmp_a", 10 * KB), "folder", True)
    add("tmp_folder/sub/b.bin", content("tmp_b", 200 * KB), "folder", True)
    add("tmp_folder/c.txt", content("tmp_c", 100), "folder", True)
    return items


def sha(b):
    return hashlib.sha256(b).hexdigest()


def populate(mnt, manifest_path):
    manifest = {}
    for path, data, group, delete in plan():
        full = os.path.join(mnt, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        manifest[path] = {"size": len(data), "sha": sha(data), "group": group, "deleted": delete}
    # Fragmented file: two files grown alternately, one fsync per chunk, so the
    # extent tree (or the indirect map) gets many entries.
    a_path, b_path = "data/frag_8m.bin", "keep/frag_partner.bin"
    a_data, b_data = content("frag_a", 8 * MB), content("frag_b", 8 * MB)
    chunk = 128 * KB
    with open(os.path.join(mnt, a_path), "wb") as fa, open(os.path.join(mnt, b_path), "wb") as fb:
        for off in range(0, 8 * MB, chunk):
            for f, d in ((fa, a_data), (fb, b_data)):
                f.write(d[off:off + chunk])
                f.flush()
                os.fsync(f.fileno())
    manifest[a_path] = {"size": len(a_data), "sha": sha(a_data), "group": "del_frag", "deleted": True}
    manifest[b_path] = {"size": len(b_data), "sha": sha(b_data), "group": "keep", "deleted": False}
    json.dump(manifest, open(manifest_path, "w"), indent=1, ensure_ascii=False)


def delete(mnt, manifest_path):
    manifest = json.load(open(manifest_path))
    for path, m in manifest.items():
        if m["deleted"] and m["group"] != "folder":
            os.remove(os.path.join(mnt, path))
    shutil.rmtree(os.path.join(mnt, "tmp_folder"))


def read_report(csv_path):
    rows = []
    if not csv_path or not os.path.exists(csv_path):
        return rows
    with open(csv_path, encoding="utf-8-sig", newline="") as f:
        for r in csv.DictReader(f):
            r["original_path"] = r["original_path"].replace("\\", "/").lstrip("/")
            rows.append(r)
    return rows


def file_sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for blk in iter(lambda: f.read(1 << 20), b""):
            h.update(blk)
    return h.hexdigest()


def tree_shas(d):
    out = {}
    if d and os.path.isdir(d):
        for root, _, files in os.walk(d):
            for n in files:
                if n.endswith(".csv") and n.startswith("OpenRecover_Report_"):
                    continue
                p = os.path.join(root, n)
                out.setdefault(file_sha(p), []).append(os.path.relpath(p, d))
    return out


def check(manifest_path, profile_path, all_csv, all_dir, del_csv, del_dir, carve_dir, out_path):
    manifest = json.load(open(manifest_path))
    prof = json.load(open(profile_path))
    all_rows = read_report(all_csv)
    del_rows = read_report(del_csv)
    by_all = {}
    for r in all_rows:
        by_all.setdefault(r["original_path"], []).append(r)
    by_del = {}
    for r in del_rows:
        by_del.setdefault(r["original_path"], []).append(r)
    anywhere = tree_shas(del_dir)
    carved = tree_shas(carve_dir if carve_dir != "-" else None)

    # sha policy: "all" = every non-empty deleted file outside folder/many is hard,
    # "none" = informational only, or a list of groups that are hard.
    sha_hard = prof.get("sha_hard", [])
    results = []

    def best(rows):
        # prefer the row that actually wrote a file
        rows = sorted(rows, key=lambda r: 0 if r.get("saved_to") else 1)
        return rows[0] if rows else None

    def row_sha(r):
        if r is None or not r.get("saved_to"):
            return None
        return r.get("sha256") or file_sha(r["saved_to"])

    ok_hard = True
    for path, m in sorted(manifest.items()):
        g = m["group"]
        res = {"path": path, "group": g, "size": m["size"], "deleted": m["deleted"], "hard": []}
        if not m["deleted"]:
            r = best(by_all.get(path, []))
            got = row_sha(r)
            if r is None:
                res["state"] = "MISSING (existing file not listed)"
                res["hard"].append("listed")
            elif m["size"] == 0 and r.get("status") == "zero_byte":
                res["state"] = "listed, empty ok"
            elif got != m["sha"]:
                res["state"] = "listed, CONTENT MISMATCH (%s)" % r.get("status")
                res["hard"].append("content")
            else:
                res["state"] = "listed, sha ok"
            if path in by_del:
                res["state"] += "; WRONGLY listed in deleted-only scan"
                res["hard"].append("not-in-deleted-scan")
        else:
            rows = by_del.get(path, [])
            r = best(rows)
            if r is None:
                # same content elsewhere (unnamed inode / lost folder)?
                where = anywhere.get(m["sha"])
                if where and m["size"] > 0:
                    res["state"] = "NOT BY NAME; data recovered as %s" % where[0]
                    res["sha_ok"] = True
                else:
                    res["state"] = "NOT FOUND"
                res["name_found"] = False
            else:
                res["name_found"] = True
                st = r.get("status")
                got = row_sha(r)
                if st == "name_only":
                    res["state"] = "name only"
                elif m["size"] == 0 and st == "zero_byte":
                    res["state"] = "name + empty file ok"
                    res["sha_ok"] = True
                elif got == m["sha"]:
                    res["state"] = "name + sha ok"
                    res["sha_ok"] = True
                else:
                    sz = r.get("written_bytes")
                    res["state"] = "name found, content differs (status=%s written=%s expected=%s)" % (
                        st, sz, m["size"])
            if g in prof.get("name_hard", []) and not res.get("name_found"):
                res["hard"].append("name")
            if g in sha_hard and m["size"] > 0 and not res.get("sha_ok"):
                res["hard"].append("sha")
            if carve_dir != "-" and g == "del_photo":
                res["carve"] = "photo carved from free space" if m["sha"] in carved else "photo not carved"
        res["pass"] = not res["hard"]
        ok_hard &= res["pass"]
        results.append(res)

    # the 'many' group is judged as a whole
    many = [r for r in results if r["group"] == "many" and r["deleted"]]
    named = sum(1 for r in many if r.get("name_found"))
    shaok = sum(1 for r in many if r.get("sha_ok"))
    summary = {
        "many_deleted": len(many), "many_named": named, "many_sha_ok": shaok,
    }
    many_ok = named >= 0.9 * len(many) or not prof.get("name_hard")
    for r in many:
        r["hard"] = [h for h in r["hard"] if h != "name"]
        r["pass"] = not r["hard"]
    ok_hard = all(r["pass"] for r in results) and many_ok
    summary["many_ok"] = many_ok
    summary["ok"] = ok_hard
    json.dump({"summary": summary, "results": results}, open(out_path, "w"), indent=1, ensure_ascii=False)

    # table (many group collapsed)
    print("    %-48s %-5s %s" % ("file", "hard", "result"))
    for r in results:
        if r["group"] == "many":
            continue
        name = r["path"] if len(r["path"]) <= 48 else r["path"][:20] + "..." + r["path"][-25:]
        extra = ("  [%s]" % r["carve"]) if "carve" in r else ""
        print("    %-48s %-5s %s%s" % (name, "PASS" if r["pass"] else "FAIL", r["state"], extra))
        if not r["pass"]:
            print("        failed requirement(s): %s" % ", ".join(r["hard"]))
    print("    many/ (%d deleted of 400): %d by name, %d with matching sha  -> %s" % (
        len(many), named, shaok, "PASS" if many_ok else "FAIL"))
    return 0 if ok_hard else 1


def compare(ref_csv, other_csv):
    """Whether two scan reports list the same files with the same content.

    A report that was not written (nothing found) counts as empty. `saved_to`
    and `source` differ by design (output folder, where the entry came from)."""
    def keyset(path):
        rows = read_report(path if path != "-" else None)
        return sorted((r["status"], r["expected_bytes"], r["written_bytes"], r["original_path"],
                       r.get("sha256", "")) for r in rows)

    a, b = keyset(ref_csv), keyset(other_csv)
    if a == b:
        print("    reports identical (%d rows)" % len(a))
        return 0
    only_a = [x for x in a if x not in b]
    only_b = [x for x in b if x not in a]
    print("    reports differ: %d rows vs %d rows; %d only in the undamaged scan, %d only in the damaged scan"
          % (len(a), len(b), len(only_a), len(only_b)))
    for tag, rows in (("undamaged only", only_a), ("damaged only", only_b)):
        for x in rows[:10]:
            print("      %s: %s" % (tag, x))
    return 1


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "populate":
        populate(sys.argv[2], sys.argv[3])
    elif cmd == "delete":
        delete(sys.argv[2], sys.argv[3])
    elif cmd == "compare":
        sys.exit(compare(sys.argv[2], sys.argv[3]))
    elif cmd == "check":
        sys.exit(check(*sys.argv[2:10]))
    else:
        sys.exit("unknown command")
