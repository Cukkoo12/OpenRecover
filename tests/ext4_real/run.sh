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

# name | mkfs program | extra mkfs args | hard sha groups (json) | optional(1) | backup-superblock scenarios(1)
declare -a CASES=(
  "ext4_4k|mkfs.ext4|-F|FULL|0|1"
  "ext4_1k|mkfs.ext4|-F -b 1024|FULL|0|1"
  "ext3|mkfs.ext3|-F|FULL|0"
  "ext2|mkfs.ext2|-F|NOJ|0"
  "ext4_nojournal|mkfs.ext4|-F -O ^has_journal|NOJ|0"
  "ext4_inline|mkfs.ext4|-F -O inline_data|FULL|0"
  "ext4_classic|mkfs.ext4|-F -O ^metadata_csum,^64bit|FULL|0|1"
  "ext4_gdtcsum|mkfs.ext4|-F -O ^metadata_csum,^64bit,uninit_bg|FULL|0|1"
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
BKTABLE=$REPORT/backup_table.md
echo "| image | damage | backup used | e2fsck -b | same names/shas as undamaged | result |" > "$BKTABLE"
echo "|---|---|---|---|---|---|" >> "$BKTABLE"

scan_and_check() {   # label image profile_json [nocarve]
  local label=$1 img=$2 prof=$3 nocarve=${4:-}
  local d=$WORK/$label
  rm -rf "$d"; mkdir -p "$d"
  echo "$prof" > "$d/profile.json"
  echo "  -- scanning $label"
  local t0=$SECONDS
  "$CLI" scan "$img" --mode quick --names --include-existing --verify --out "$d/all" --save "$d/scan.orscan" > "$d/all.log" 2>&1 || { echo "  CLI (existing+deleted scan) failed"; tail -5 "$d/all.log"; return 1; }
  "$CLI" scan "$img" --mode quick --names --verify --out "$d/del" > "$d/del.log" 2>&1 || { echo "  CLI (deleted-only scan) failed"; tail -5 "$d/del.log"; return 1; }
  local carve_dir=$d/carve
  if [ -n "$nocarve" ]; then
    carve_dir=-
  else
    "$CLI" scan "$img" --mode carve --free-space --types photos --out "$d/carve" > "$d/carve.log" 2>&1 || echo "  (free-space carve failed, informational)"
  fi
  echo "  scans took $((SECONDS - t0))s"
  grep -E "^Note:|^Done|^Recovered" "$d/all.log" "$d/del.log" | sed 's/^/    /' || true
  [ -s "$d/scan.orscan" ] || { echo "  .orscan was not written"; return 1; }
  local all_csv del_csv
  # no report is written when a scan found nothing
  all_csv=$(ls "$d"/all/OpenRecover_Report_*.csv 2>/dev/null | head -1 || true)
  del_csv=$(ls "$d"/del/OpenRecover_Report_*.csv 2>/dev/null | head -1 || true)
  [ -z "$all_csv" ] || cp "$all_csv" "$REPORT/${label}_all.csv"
  [ -z "$del_csv" ] || cp "$del_csv" "$REPORT/${label}_deleted.csv"
  python3 -I "$HERE/gen.py" check "$d/../$label.manifest.json" "$d/profile.json" "$all_csv" "$d/all" "$del_csv" "$d/del" "$carve_dir" "$REPORT/${label}_result.json"
}

# Layout of the backup superblocks / group descriptor tables as dumpe2fs reports
# them, then four kinds of damage to a copy of the (cleanly unmounted) image:
#   nosb        primary superblock zeroed
#   nogdt       primary group descriptor table zeroed
#   gdtpart     first descriptor of the primary table overwritten with 0xFF
#   nosb_nogdt  both zeroed
# Hard requirements for each: e2fsck -b can use the backup too, openrecover says it
# used a backup (from a group that really holds one), and its reports (existing
# files with correct sha, deleted-file results) equal those of the undamaged image.
backup_scenarios() {  # name image profile_json
  local name=$1 img=$2 prof=$3
  local hdr=$REPORT/$name.dumpe2fs.txt full=$REPORT/$name.dumpe2fs.groups.txt
  local bs first bpg uuid
  bs=$(awk '/^Block size:/{print $3}' "$hdr")
  first=$(awk '/^First block:/{print $3}' "$hdr")
  bpg=$(awk '/^Blocks per group:/{print $4}' "$hdr")
  uuid=$(awk '/^Filesystem UUID:/{print $3}' "$hdr")
  dumpe2fs "$img" > "$full" 2>/dev/null || true
  # lines: "P <sb block> <gdt first> <gdt last>" or "<group> <sb block> <gdt first> <gdt last>"
  awk '/^Group [0-9]+:/{g=$2; sub(":","",g)}
       /^  Primary superblock at/{sb=$4; sub(",","",sb); split($8,r,"-"); print "P", sb, r[1], r[2]}
       /^  Backup superblock at/{sb=$4; sub(",","",sb); split($8,r,"-"); print g, sb, r[1], r[2]}' "$full" > "$REPORT/$name.layout.txt"
  echo
  echo "=== $name backup scenarios: block size $bs, first block $first, $bpg blocks/group"
  sed 's/^/  layout: /' "$REPORT/$name.layout.txt" | head -12
  local psb="" pg0="" pg1="" bgroups=" " bsb="" bg0="" bg1="" g sb a b
  while read -r g sb a b; do
    if [ "$g" = P ]; then
      if [ -z "$psb" ]; then psb=$sb; pg0=$a; pg1=$b; fi
      continue
    fi
    bgroups="$bgroups$g "
    if [ -z "$bsb" ]; then bsb=$sb; bg0=$a; bg1=$b; fi
  done < "$REPORT/$name.layout.txt"
  local layout_ok=1
  if [ -z "$psb" ] || [ -z "$bsb" ]; then
    echo "  FAIL layout: no primary or no backup superblock in the dumpe2fs output"; layout_ok=0
  else
    # sparse_super: the first backup is in group 1, its descriptor table follows it
    if [ "$bsb" != "$((first + bpg))" ] || [ "$bg0" != "$((bsb + 1))" ] || [ "$bg1" != "$((bsb + 1 + pg1 - pg0))" ] || [[ "$bgroups" != " 1 "* ]]; then
      echo "  FAIL layout: first backup not where expected (sb $bsb, gdt $bg0-$bg1, groups$bgroups)"; layout_ok=0
    fi
    # the backup superblock itself reads back, same UUID
    local bu
    bu=$(dumpe2fs -h -o superblock="$bsb" -o blocksize="$bs" "$img" 2>/dev/null | awk '/^Filesystem UUID:/{print $3}')
    if [ "$bu" != "$uuid" ]; then
      echo "  FAIL layout: backup superblock at $bsb unreadable or different UUID ('$bu' vs '$uuid')"; layout_ok=0
    fi
  fi
  if [ $layout_ok = 1 ]; then
    echo "  layout ok: primary sb $psb, gdt $pg0-$pg1; backups in groups$bgroups(first at block $bsb, gdt $bg0-$bg1)"
  else
    fails=$((fails+1))
    echo "| $name | (layout) | - | - | - | FAIL |" >> "$BKTABLE"
    ROWS+=("| ${name}_layout | FAIL | backup superblock layout |")
    return
  fi

  local var
  for var in nosb nogdt gdtpart nosb_nogdt; do
    local label=${name}_$var dmg=$WORK/${name}_$var.img
    echo "  -- $label"
    cp --sparse=always "$img" "$dmg"
    case $var in
      nosb|nosb_nogdt) dd if=/dev/zero of="$dmg" bs=1024 seek=1 count=1 conv=notrunc status=none ;;
    esac
    case $var in
      nogdt|nosb_nogdt) dd if=/dev/zero of="$dmg" bs="$bs" seek="$pg0" count="$((pg1 - pg0 + 1))" conv=notrunc status=none ;;
      gdtpart) head -c 32 /dev/zero | tr '\0' '\377' | dd of="$dmg" bs=1 seek="$((pg0 * bs))" conv=notrunc status=none ;;
    esac
    cp "$WORK/$name.manifest.json" "$WORK/$label.manifest.json"

    # cross-check: e2fsck can work from the backup (read-only), so the backup is sane
    local frc=0 fsck_res=ok
    e2fsck -fn -b "$bsb" -B "$bs" "$dmg" > "$REPORT/$label.fsck.txt" 2>&1 || frc=$?
    if [ "$frc" -ge 8 ] || ! grep -q "^Pass 1" "$REPORT/$label.fsck.txt"; then fsck_res="FAIL(rc=$frc)"; fi
    echo "  e2fsck -b $bsb: exit $frc -> $fsck_res"

    local ok=PASS
    scan_and_check "$label" "$dmg" "$prof" nocarve || ok=FAIL
    local d=$WORK/$label want used="-" same=ok line kind cmp_out
    case $var in
      nosb|nosb_nogdt) want="Primary superblock damaged; using backup from group" ;;
      *) want="Primary group descriptors damaged; using backup from group" ;;
    esac
    line=$(grep -h -m1 -F "$want" "$d/all.log" "$d/del.log" 2>/dev/null | head -1 || true)
    if [ -z "$line" ]; then
      echo "  FAIL: expected a note '$want N' in the scan output"; ok=FAIL; used="no warning"
    else
      used=${line##* }
      if [[ "$bgroups" != *" $used "* ]]; then
        echo "  FAIL: group $used is not a group with a backup superblock ($bgroups)"; ok=FAIL; used="group $used?"
      else
        used="group $used"
      fi
      # both scans must say it
      if ! grep -q -F "$want" "$d/all.log" || ! grep -q -F "$want" "$d/del.log"; then
        echo "  FAIL: warning missing from one of the scans"; ok=FAIL
      fi
    fi
    # same results as the undamaged image
    for kind in all deleted; do
      if ! cmp_out=$(python3 -I "$HERE/gen.py" compare "$REPORT/${name}_$kind.csv" "$REPORT/${label}_$kind.csv" 2>&1); then
        echo "  FAIL: $kind report differs from the undamaged image"; echo "$cmp_out"; same=DIFFERS; ok=FAIL
      fi
    done
    [ "$fsck_res" = ok ] || ok=FAIL
    echo "| $name | $var | $used | $fsck_res | $same | $ok |" >> "$BKTABLE"
    ROWS+=("| $label | $ok | backup superblock scenario ($var) |")
    [ $ok = PASS ] || fails=$((fails+1))
    rm -f "$dmg"
  done
}

run_case() {  # spec
  IFS='|' read -r name prog args shaname optional backup <<< "$1"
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
  if [ "${backup:-0}" = 1 ]; then backup_scenarios "$name" "$img" "$prof"; fi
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
{
  echo
  echo "### Backup superblock / group descriptor scenarios (hard requirements)"
  echo
  cat "$BKTABLE"
} | tee -a "$SUMMARY"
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
