#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# gensystray 3 with real tray hosts, in a container on Xvfb (host architecture, Debian 13):
#   ./debug/rust/desktop.sh i3      i3 + i3bar (XEmbed)
#   ./debug/rust/desktop.sh kde     KDE Plasma 6 system tray (StatusNotifierItem)
#   ./debug/rust/desktop.sh sway    sway with waybar's tray (StatusNotifierItem, Wayland, headless)
#   ./debug/rust/desktop.sh v2-i3   gensystray 2 on i3, as a baseline (needs legacy/v2/deps:
#                                   git submodule update --init)
#   ./debug/rust/desktop.sh         i3, kde and sway
#   ./debug/rust/desktop.sh showcase [DESKTOP...]   the chart demos (showcase.sh), shot on each
#                                   desktop into out/desktop/showcase; no checks
# Builds the image (on top of `build.sh native`) and gensystray when needed. Screenshots and logs
# go to debug/rust/out/desktop/. See desktop_test.sh for the cases.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=$here/out/desktop
mkdir -p "$out"
docker image inspect gensystray-rust-linux-native >/dev/null 2>&1 || docker build -f "$here/Dockerfile.native" -t gensystray-rust-linux-native "$here"
docker build -q -f "$here/Dockerfile.desktop" -t gensystray-desktop "$here" >/dev/null
run() {
	name=$1; shift
	docker run --rm --name "gst-desk-$name" \
		-v "$repo:/src:ro" -v "$out:/out" \
		-v gensystray-rust-cargo-native:/cargo -v gst-desk-target:/target -v gst-desk-v2:/v2 \
		gensystray-desktop "$@"
}
run build sh -c 'cargo build -q -p gensystray -p gensystray-xembed'
# the v2 baseline: build gensystray 2 from legacy/v2 (GST_V2_SRC overrides, for a checkout whose
# submodules are elsewhere); without its submodules, the last build in the volume is used
v2src=${GST_V2_SRC:-$repo/legacy/v2}
case " ${*:-} " in *" v2-i3 "*)
	if [ -f "$v2src/deps/libucl/src/ucl_parser.c" ]; then
		docker run --rm --name gst-desk-v2build -v "$v2src:/v2src:ro" -v gst-desk-v2:/v2 \
			gensystray-desktop sh -c 'rm -rf /v2/src && cp -r /v2src /v2/src && cd /v2/src &&
				make clean >/dev/null 2>&1; make >/dev/null'
	else
		echo "$v2src/deps is empty (git submodule update --init); using the last v2 build, if any"
	fi ;;
esac
mode=
[ "${1:-}" = showcase ] && { mode=showcase; shift; }
status=0
for desk in ${@:-i3 kde sway}; do
	if [ -n "$mode" ]; then
		echo "===== $desk (showcase)"
		run "$desk" /src/debug/rust/desktop_test.sh "$desk" showcase 2>&1 | tee "$out/${desk}_showcase.log" \
			| grep -E '^(---|  )' || true
		continue
	fi
	echo "===== $desk"
	run "$desk" /src/debug/rust/desktop_test.sh "$desk" 2>&1 | tee "$out/$desk.log" | grep -E '^(---|PASS|FAIL|ALL|SOME)' || true
	grep -q '^ALL PASSED' "$out/$desk.log" || status=1
done
exit $status
