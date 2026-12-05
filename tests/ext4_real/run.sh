#!/usr/bin/env bash
# Builds real ext2/3/4 images with mkfs, fills them through a loop mount, deletes
# files, and checks that openrecover-cli finds and recovers them.
#
#   tests/ext4_real/run.sh            (needs sudo, e2fsprogs, python3; CLI built with cargo build --release)
#
# Env: CLI (path to openrecover-cli), WORK (scratch/report dir), ONLY (space separated case names)
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLI=${CLI:-$ROOT/target/release/openrecover-cli}
WORK=${WORK:-/tmp/ext4_real}
IMG_SIZE=${IMG_SIZE:-400M}
REPORT=$WORK/report
mkdir -p "$REPORT"
exec > >(tee -a "$REPORT/log.txt") 2>&1
SUMMARY=$REPORT/summary.md
: > "$SUMMARY"

[ -x "$CLI" ] || { echo "CLI not found: $CLI"; exit 2; }
echo "mke2fs: $(mke2fs -V 2>&1 | head -1)   kernel: $(uname -r)"
MNT=""
cleanup() { if [ -n "$MNT" ] && mountpoint -q "$MNT" 2>/dev/null; then sudo umount "$MNT" || true; fi; }
trap cleanup EXIT

# name | mkfs program | extra mkfs args | hard sha groups (json) | optional(1)
declare -a CASES=(
  "ext4_4k|mkfs.ext4|-F|FULL|0"
  "ext4_1k|mkfs.ext4|-F -b 1024|FULL|0"
  "ext3|mkfs.ext3|-F|FULL|0"
  "ext2|mkfs.ext2|-F|NOJ|0"
  "ext4_nojournal|mkfs.ext4|-F -O ^has_journal|NOJ|0"
  "ext4_inline|mkfs.ext4|-F -O inline_data|FULL|0"
  "ext4_classic|mkfs.ext4|-F -O ^metadata_csum,^64bit|FULL|0"
  "ext4_orphan|mkfs.ext4|-F -O orphan_file|FULL|1"
)
# Hard requirements. With a journal, deleted names and content both come back
# from its older copies. Without one (ext2, ext4 ^has_journal) a kernel since
# 5.10 wipes the name from the folder block and the block map from the inode,
# so there is nothing to find by name: only reported, not required.
PROF_FULL='{"name_hard":["del","del_empty","del_photo","del_frag"],"sha_hard":["del","del_photo","del_frag"]}'
PROF_NOJ='{"name_hard":[],"sha_hard":[]}'

fails=0
declare -a ROWS=()

scan_and_check() {   # label image profile_json
  local label=$1 img=$2 prof=$3
  local d=$WORK/$label
  rm -rf "$d"; mkdir -p "$d"
  echo "$prof" > "$d/profile.json"
  echo "  -- scanning $label"
  local t0=$SECONDS
  "$CLI" scan "$img" --mode quick --names --include-existing --verify --out "$d/all" --save "$d/scan.orscan" > "$d/all.log" 2>&1 || { echo "  CLI (existing+deleted scan) failed"; tail -5 "$d/all.log"; return 1; }
  "$CLI" scan "$img" --mode quick --names --verify --out "$d/del" > "$d/del.log" 2>&1 || { echo "  CLI (deleted-only scan) failed"; tail -5 "$d/del.log"; return 1; }
  "$CLI" scan "$img" --mode carve --free-space --types photos --out "$d/carve" > "$d/carve.log" 2>&1 || echo "  (free-space carve failed, informational)"
  echo "  scans took $((SECONDS - t0))s"
  grep -E "^Note:|^Done|^Recovered" "$d/all.log" "$d/del.log" | sed 's/^/    /' || true
  [ -s "$d/scan.orscan" ] || { echo "  .orscan was not written"; return 1; }
  local all_csv del_csv
  # no report is written when a scan found nothing
  all_csv=$(ls "$d"/all/OpenRecover_Report_*.csv 2>/dev/null | head -1 || true)
  del_csv=$(ls "$d"/del/OpenRecover_Report_*.csv 2>/dev/null | head -1 || true)
  [ -z "$all_csv" ] || cp "$all_csv" "$REPORT/${label}_all.csv"
  [ -z "$del_csv" ] || cp "$del_csv" "$REPORT/${label}_deleted.csv"
  python3 -I "$HERE/gen.py" check "$d/../$label.manifest.json" "$d/profile.json" "$all_csv" "$d/all" "$del_csv" "$d/del" "$d/carve" "$REPORT/${label}_result.json"
}

run_case() {  # spec
  IFS='|' read -r name prog args shaname optional <<< "$1"
  if [ -n "${ONLY:-}" ] && [[ " $ONLY " != *" $name "* ]]; then return; fi
  local profvar=PROF_$shaname
  local img=$WORK/$name.img
  MNT=$WORK/mnt_$name
  echo
  echo "=== $name: $prog $args"
  rm -f "$img"; mkdir -p "$MNT"
  truncate -s "$IMG_SIZE" "$img"
  # shellcheck disable=SC2086
  if ! "$prog" -q $args "$img" > "$REPORT/$name.mkfs.log" 2>&1; then
    cat "$REPORT/$name.mkfs.log"
    if [ "$optional" = 1 ]; then
      echo "SKIP $name (mkfs not supported here)"; ROWS+=("| $name | SKIP | mkfs unsupported |"); return
    fi
    echo "FAIL $name: mkfs failed"; fails=$((fails+1)); ROWS+=("| $name | FAIL | mkfs failed |"); return
  fi
  dumpe2fs -h "$img" > "$REPORT/$name.dumpe2fs.txt" 2>&1 || true
  grep -E "^Filesystem features|^Block size|^Inode size|^Journal size" "$REPORT/$name.dumpe2fs.txt" | sed 's/^/  /'

  sudo mount -o loop,noatime "$img" "$MNT"
  sudo chown "$(id -u):$(id -g)" "$MNT"
  python3 -I "$HERE/gen.py" populate "$MNT" "$WORK/$name.manifest.json"
  sync; sleep 7; sync          # let jbd2 commit (and checkpoint) the creation transactions
  python3 -I "$HERE/gen.py" delete "$MNT" "$WORK/$name.manifest.json"
  sync; sleep 1; sync
  local prof=${!profvar}

  local dirty=""
  if [ "$name" = ext4_4k ]; then
    # copy of the image while still mounted: the journal is not marked clean
    dirty=$WORK/${name}_dirty.img
    cp --sparse=always "$img" "$dirty"
    cp "$WORK/$name.manifest.json" "$WORK/${name}_dirty.manifest.json"
  fi
  sudo umount "$MNT"; MNT=""
  sudo e2fsck -fn "$img" > "$REPORT/$name.fsck.txt" 2>&1 || echo "  (e2fsck reported problems, see report)"

  local ok=PASS
  scan_and_check "$name" "$img" "$prof" || ok=FAIL
  ROWS+=("| $name | $ok | $prog $args |")
  [ $ok = PASS ] || fails=$((fails+1))
  if [ -n "$dirty" ]; then
    ok=PASS
    scan_and_check "${name}_dirty" "$dirty" "$prof" || ok=FAIL
    ROWS+=("| ${name}_dirty | $ok | snapshot of the mounted ext4_4k fs (journal not clean) |")
    [ $ok = PASS ] || fails=$((fails+1))
    rm -f "$dirty"
  fi
  rm -f "$img"
}

for c in "${CASES[@]}"; do run_case "$c"; done
echo
echo "================ SUMMARY ================"
python3 -I - "$REPORT" <<'PY' | tee "$SUMMARY"
import glob, json, os, sys
rep = sys.argv[1]
print("| image | result | many/ named | many/ sha ok | files named | files sha ok (of deleted) |")
print("|---|---|---|---|---|---|")
bad = 0
for p in sorted(glob.glob(os.path.join(rep, "*_result.json"))):
    d = json.load(open(p))
    name = os.path.basename(p)[:-len("_result.json")]
    s = d["summary"]
    dele = [r for r in d["results"] if r["deleted"] and r["group"] != "many"]
    named = sum(1 for r in dele if r.get("name_found"))
    sha = sum(1 for r in dele if r.get("sha_ok"))
    res = "PASS" if s["ok"] else "FAIL"
    bad += (not s["ok"])
    print("| %s | %s | %d/%d | %d/%d | %d/%d | %d/%d |" % (name, res, s["many_named"], s["many_deleted"], s["many_sha_ok"], s["many_deleted"], named, len(dele), sha, len(dele)))
print()
for p in sorted(glob.glob(os.path.join(rep, "*_result.json"))):
    d = json.load(open(p))
    name = os.path.basename(p)[:-len("_result.json")]
    print("#### %s" % name)
    for r in d["results"]:
        if r["group"] == "many": continue
        print("- `%s` (%s): %s %s" % (r["path"][:60], r["group"], "PASS" if r["pass"] else "**FAIL**", r["state"]))
PY
cat "$SUMMARY" >> "${GITHUB_STEP_SUMMARY:-/dev/null}" 2>/dev/null || true

for row in "${ROWS[@]:-}"; do echo "$row"; done
bad=$(python3 -I - "$REPORT" <<'PY'
import glob, json, os, sys
print(sum(1 for p in glob.glob(os.path.join(sys.argv[1], "*_result.json")) if not json.load(open(p))["summary"]["ok"]))
PY
)
echo "failed images: $((fails)) (mkfs/CLI errors or hard requirements: $bad)"
[ "$fails" -eq 0 ] && [ "$bad" -eq 0 ] || { echo "FAILED"; exit 1; }
echo "all hard requirements met"
