#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Lays out one gensystray install: install-tree.sh BIN_DIR DESTDIR PREFIX
#   BIN_DIR  folder with the built gensystray and gensystray-xembed (e.g. target/release)
#   DESTDIR  staging root ("" or / for a direct install)
#   PREFIX   /usr for packages, /usr/local for the tarball
# Used by the Arch PKGBUILD and the release tarballs, so both install the same files.
set -eu
bin=$1 dest=$2 prefix=$3
src=$(cd "$(dirname "$0")/../.." && pwd)
p="$dest$prefix"

install -Dm755 "$bin/gensystray" "$p/bin/gensystray"
install -Dm755 "$bin/gensystray-xembed" "$p/bin/gensystray-xembed"

for s in 16 32 64 128 256 512; do
    install -Dm644 "$src/assets/v3/app/gensystray-$s.png" "$p/share/icons/hicolor/${s}x$s/apps/gensystray.png"
done
install -Dm644 "$src/assets/v3/app/gensystray.svg" "$p/share/icons/hicolor/scalable/apps/gensystray.svg"
install -Dm644 "$src/packaging/linux/gensystray.desktop" "$p/share/applications/gensystray.desktop"

# the user unit points at this install's binary
install -d "$p/lib/systemd/user"
sed "s|^ExecStart=.*|ExecStart=$prefix/bin/gensystray|" "$src/packaging/linux/gensystray.service" \
    > "$p/lib/systemd/user/gensystray.service"
chmod 644 "$p/lib/systemd/user/gensystray.service"

for f in README.md docs/CONFIG.md docs/MIGRATING.md; do
    install -Dm644 "$src/$f" "$p/share/doc/gensystray/$(basename "$f")"
done
for f in "$src"/examples/*.cfg; do
    install -Dm644 "$f" "$p/share/doc/gensystray/examples/$(basename "$f")"
done
install -Dm644 "$src/LICENSE" "$p/share/licenses/gensystray/LICENSE"
