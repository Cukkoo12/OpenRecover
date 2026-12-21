#!/usr/bin/env bash
# Builds a Debian / Ubuntu package from release binaries.
#
#   packaging/linux/build-deb.sh <version> <dir with openrecover and openrecover-cli> <output.deb>
#
# The binaries only link glibc; the window system libraries are loaded at run
# time, so they are listed as dependencies here.
set -euo pipefail

VERSION=${1#v}
BIN=$2
OUT=$3
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
PKG=$(mktemp -d)
chmod 755 "$PKG"
trap 'rm -rf "$PKG"' EXIT

install -Dm755 "$BIN/openrecover" "$PKG/usr/bin/openrecover"
install -Dm755 "$BIN/openrecover-cli" "$PKG/usr/bin/openrecover-cli"
install -Dm644 "$HERE/openrecover.desktop" "$PKG/usr/share/applications/openrecover.desktop"
install -Dm644 "$ROOT/docs/icon_256.png" "$PKG/usr/share/icons/hicolor/256x256/apps/openrecover.png"
install -Dm644 "$ROOT/LICENSE" "$PKG/usr/share/doc/openrecover/copyright"
install -Dm644 "$ROOT/README.md" "$PKG/usr/share/doc/openrecover/README.md"

mkdir -p "$PKG/DEBIAN"
cat > "$PKG/DEBIAN/control" <<CONTROL
Package: openrecover
Version: $VERSION
Section: utils
Priority: optional
Architecture: amd64
Depends: libc6 (>= 2.35), libgl1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcursor1, libxi6, libxrandr2
Recommends: pkexec | policykit-1, libwayland-client0, libwayland-egl1, xdg-desktop-portal
Installed-Size: $(du -sk "$PKG/usr" | cut -f1)
Maintainer: Cukkoo12 <https://github.com/Cukkoo12/OpenRecover>
Homepage: https://github.com/Cukkoo12/OpenRecover
Description: Free, open-source file recovery
 Finds and recovers deleted files from SSDs, hard disks, USB drives, SD cards
 and disk images (NTFS, exFAT, FAT32, ext2/3/4 and deep scanning by file
 signatures). Drives are only read; nothing is written to them.
CONTROL

dpkg-deb --root-owner-group --build "$PKG" "$OUT"
