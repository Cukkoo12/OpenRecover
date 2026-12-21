#!/usr/bin/env bash
# Builds a FAT32 volume with mkfs and mtools, deletes files from it, splits it
# into Linux md RAID 5 members (each layout) with split_raid.py, and checks
# that openrecover-cli brings the deleted files back through the array, with
# all disks and with one missing.
#
#   tests/raid_real/run.sh   (needs dosfstools, mtools, python3; CLI built with
#                             cargo build --release; reuses tests/fat_real/gen.py)
#
# Env: CLI (path to openrecover-cli), WORK (scratch dir)
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLI=${CLI:-$ROOT/target/release/openrecover-cli}
WORK=${WORK:-/tmp/raid_real}
[ -x "$CLI" ] || { echo "CLI not found: $CLI"; exit 2; }
export MTOOLS_SKIP_CHECK=1 LC_ALL=C.UTF-8

rm -rf "$WORK"; mkdir -p "$WORK"; cd "$WORK"
python3 "$ROOT/tests/fat_real/gen.py" src
mkfs.vfat -F 32 -C vol.img 98304 > /dev/null 2>&1
(cd src
 find . -mindepth 1 -type d | sort | while read -r d; do mmd -i "$WORK/vol.img" "::${d#./}"; done
 find . -type f | sort | while read -r f; do mcopy -i "$WORK/vol.img" "$f" "::${f#./}"; done)
mdel -i vol.img "::DCIM/100CANON/IMG_0002.JPG"
mdeltree -i vol.img ::Buyuk
want=151

count() {
  python3 - "$1" <<'PY'
import hashlib, os, sys
def h(p):
    with open(p, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()
want = {h("src/DCIM/100CANON/IMG_0002.JPG")} | {h(os.path.join("src/Buyuk", f)) for f in os.listdir("src/Buyuk")}
got = {h(os.path.join(d, f)) for d, _, fs in os.walk(sys.argv[1]) for f in fs}
print(len(want & got))
PY
}

fail=0
for layout in ls la rs ra; do
  python3 "$HERE/split_raid.py" vol.img 3 65536 "$layout" d1.img d2.img d3.img
  for members in "d3.img,d1.img,d2.img" "d1.img,d3.img"; do
    rm -rf out
    "$CLI" scan "md:$members" --mode quick --old-records --out out > scan.log 2>&1
    got=$(count out)
    if [ "$got" -ge "$want" ]; then
      echo "ok    raid5 $layout md:$members: $got of $want deleted files back"
    else
      echo "FAIL  raid5 $layout md:$members: $got of $want deleted files back"; tail -5 scan.log; fail=1
    fi
  done
done
exit $fail
