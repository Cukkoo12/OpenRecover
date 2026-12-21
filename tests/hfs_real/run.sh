#!/usr/bin/env bash
# Builds HFS+ images with gen.py (on a volume made by mkfs.hfsplus, checked by
# fsck.hfsplus) and checks that openrecover-cli lists the files on them and
# brings the deleted ones back.
#
#   tests/hfs_real/run.sh   (needs hfsprogs, python3; CLI built with
#                            cargo build --release)
#
# Env: CLI (path to openrecover-cli), WORK (scratch dir)
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLI=${CLI:-$ROOT/target/release/openrecover-cli}
WORK=${WORK:-/tmp/hfs_real}
[ -x "$CLI" ] || { echo "CLI not found: $CLI"; exit 2; }

rm -rf "$WORK"; mkdir -p "$WORK"
fail=0
check() { # name expected_dir out_dir want_matched [wrong_allowed]
  read -r got total wrong < <(python3 "$HERE/check.py" "$2" "$3" 2> "$WORK/${1//\//_}.missing")
  if [ "$got" -ge "$4" ] && [ "$wrong" -le "${5:-0}" ]; then
    echo "ok    $1: $got of $total files back"
  else
    echo "FAIL  $1: $got of $total back ($4 expected), $wrong with other content"
    cat "$WORK/${1//\//_}.missing"; fail=1
  fi
}

# name | gen options | deleted files expected back | with other content
CASES=(
  "journal||10|0"
  "no_journal|nojournal|1|0"
  "reused|reuse|9|1"
)
for c in "${CASES[@]}"; do
  IFS='|' read -r name opts want other <<< "$c"
  img="$WORK/$name.img"
  truncate -s 64M "$img"
  mkfs.hfsplus -J -s -v Test "$img" > /dev/null
  python3 "$HERE/gen.py" "$img" "$WORK/src_$name" $opts > /dev/null
  if [ -z "$opts" ] && ! fsck.hfsplus -n -f "$img" > "$WORK/$name.fsck" 2>&1; then
    echo "FAIL  $name: fsck.hfsplus does not accept the image"; cat "$WORK/$name.fsck"; fail=1
  fi
  "$CLI" scan "$img" --mode quick --include-existing --out "$WORK/out_$name" > "$WORK/$name.log" 2>&1
  check "$name/live" "$WORK/src_$name/live" "$WORK/out_$name" 22
  # Deleted files only: those not overwritten must come back as they were.
  check "$name/deleted" "$WORK/src_$name/deleted" "$WORK/out_$name" "$want" "$other"
done
if ! grep -q "^overwritten,.*IMG_0003.JPG" "$WORK"/out_reused/OpenRecover_Report_*.csv; then
  echo "FAIL  reused: the overwritten photo is not marked so"; fail=1
fi
# A volume inside an HFS wrapper is found too.
truncate -s 64M "$WORK/wrapped.img"
mkfs.hfsplus -w -v Test "$WORK/wrapped.img" > /dev/null
if "$CLI" scan "$WORK/wrapped.img" --mode quick --include-existing > "$WORK/wrapped.log" 2>&1 &&
   grep -q "No deleted HFS+ entries" "$WORK/wrapped.log"; then
  echo "ok    wrapped: the HFS+ volume inside an HFS wrapper is read"
else
  echo "FAIL  wrapped"; cat "$WORK/wrapped.log"; fail=1
fi
exit $fail
