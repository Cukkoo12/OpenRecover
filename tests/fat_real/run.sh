#!/usr/bin/env bash
# Builds real FAT32 and exFAT images, fills them, quick-formats them (with the
# same and with another cluster size) and checks that openrecover-cli
# --old-records brings the files back with their folders.
#
#   tests/fat_real/run.sh   (needs sudo, dosfstools, mtools, exfatprogs, exfat-fuse,
#                            python3; CLI built with cargo build --release)
#
# Env: CLI (path to openrecover-cli), WORK (scratch dir)
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CLI=${CLI:-$ROOT/target/release/openrecover-cli}
WORK=${WORK:-/tmp/fat_real}
[ -x "$CLI" ] || { echo "CLI not found: $CLI"; exit 2; }
SUDO=$([ "$(id -u)" = 0 ] && echo "" || echo sudo)
export MTOOLS_SKIP_CHECK=1 LC_ALL=C.UTF-8

rm -rf "$WORK"; mkdir -p "$WORK/mnt"
python3 "$HERE/gen.py" "$WORK/src"
# Something in front, so a format with other cluster sizes, whose FAT is
# bigger, doesn't land on the old folders.
head -c 8M /dev/urandom > "$WORK/filler.bin"

fill_fat32() {
  mcopy -i "$1" "$WORK/filler.bin" ::filler.bin
  (cd "$WORK/src"
   find . -mindepth 1 -type d | sort | while read -r d; do mmd -i "$1" "::${d#./}"; done
   find . -type f | sort | while read -r f; do mcopy -i "$1" "$f" "::${f#./}"; done)
}

fill_exfat() {
  local dev; dev=$($SUDO losetup -f --show "$1")
  $SUDO mount.exfat-fuse "$dev" "$WORK/mnt"
  $SUDO cp "$WORK/filler.bin" "$WORK/mnt/"
  $SUDO cp -r "$WORK/src/." "$WORK/mnt/"
  sync; $SUDO umount "$WORK/mnt"; $SUDO losetup -d "$dev"
}

# name | file system | first format | quick format after filling | files expected back
CASES=(
  "fat32_same|fat32|-F 32 -s 8|-F 32 -s 8|157"
  "fat32_other_clusters|fat32|-F 32 -s 8|-F 32 -s 1|157"
  "exfat_same|exfat||-c 4096|157"
  "exfat_other_clusters|exfat||-c 32768|157"
)
fail=0
for c in "${CASES[@]}"; do
  IFS='|' read -r name fs first again want <<< "$c"
  img="$WORK/$name.img"
  truncate -s 256M "$img"
  if [ "$fs" = fat32 ]; then
    mkfs.vfat $first "$img" > /dev/null 2>&1; fill_fat32 "$img"; mkfs.vfat $again "$img" > /dev/null 2>&1
  else
    mkfs.exfat $first "$img" > /dev/null; fill_exfat "$img"; mkfs.exfat $again "$img" > /dev/null
  fi
  "$CLI" scan "$img" --mode quick --old-records --out "$WORK/out_$name" > "$WORK/$name.log" 2>&1
  read -r got total < <(python3 "$HERE/check.py" "$WORK/src" "$WORK/out_$name" 2> "$WORK/$name.missing")
  if [ "$got" -ge "$want" ]; then
    echo "ok    $name: $got of $total files back"
  else
    echo "FAIL  $name: $got of $total files back, $want expected"; cat "$WORK/$name.missing"; fail=1
  fi
done
exit $fail
