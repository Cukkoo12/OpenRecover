#!/usr/bin/env bash
# Checks openrecover-cli on a real APFS container made on a Mac: its files
# against 7-Zip's reading of it, then deleted files put in by inject.py.
#
#   APFS_IMG=apfs.raw tests/apfs_real/run.sh
#
# apfs.raw is the dfVFS test image (log2timeline/dfvfs, test_data/apfs.raw).
# Needs python3 and 7z; CLI built with cargo build --release.
# Env: CLI (path to openrecover-cli), WORK (scratch dir), APFS_IMG
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLI=${CLI:-$ROOT/target/release/openrecover-cli}
WORK=${WORK:-/tmp/apfs_real}
IMG=${APFS_IMG:?set APFS_IMG to the dfVFS apfs.raw}
[ -x "$CLI" ] || { echo "CLI not found: $CLI"; exit 2; }

rm -rf "$WORK"; mkdir -p "$WORK/ref"
fail=0
(cd "$WORK/ref" && 7z x -y "$IMG" > /dev/null)
# 7-Zip also writes resource forks and attributes as name:stream files, and
# symbolic links, which a scan does not list.
find "$WORK/ref" \( -name "*:*" -o -type l \) -delete
check() { # name expected_dir out_dir want
  read -r got total wrong < <(python3 "$ROOT/tests/hfs_real/check.py" "$2" "$3" 2> "$WORK/$1.missing")
  if [ "$got" -ge "$4" ] && [ "$wrong" = 0 ]; then
    echo "ok    $1: $got of $total files back"
  else
    echo "FAIL  $1: $got of $total back ($4 expected), $wrong with other content"
    cat "$WORK/$1.missing"; fail=1
  fi
}
status() { grep -h "$2" "$WORK"/out_"$1"/OpenRecover_Report_*.csv | cut -d, -f1; }

"$CLI" scan "$IMG" --mode quick --include-existing --out "$WORK/out_live" > "$WORK/live.log" 2>&1
check live "$WORK/ref" "$WORK/out_live" "$(find "$WORK/ref" -type f | wc -l)"

python3 "$HERE/inject.py" "$IMG" "$WORK/inj.img" "$WORK/exp" > /dev/null
"$CLI" scan "$WORK/inj.img" --mode quick --out "$WORK/out_quick" > "$WORK/quick.log" 2>&1
check checkpoint "$WORK/exp/deleted/a_directory" "$WORK/out_quick/a_directory" 1
if [ -e "$WORK/out_quick/silinen.txt" ]; then
  echo "FAIL  quick: the lone old node is only read with --old-records"; fail=1
fi
"$CLI" scan "$WORK/inj.img" --mode quick --old-records --out "$WORK/out_whole" > "$WORK/whole.log" 2>&1
check old_nodes "$WORK/exp/deleted" "$WORK/out_whole" 2
[ "$(status whole silinen.txt)" = recovered ] || { echo "FAIL  silinen.txt is not intact"; fail=1; }

python3 "$HERE/inject.py" "$IMG" "$WORK/reuse.img" "$WORK/exp_reuse" reuse > /dev/null
"$CLI" scan "$WORK/reuse.img" --mode quick --old-records --out "$WORK/out_reuse" > "$WORK/reuse.log" 2>&1
if [ "$(status reuse silinen.txt)" = overwritten ]; then
  echo "ok    reuse: a deleted file on blocks in use is marked overwritten"
else
  echo "FAIL  reuse: silinen.txt is $(status reuse silinen.txt)"; fail=1
fi
exit $fail
