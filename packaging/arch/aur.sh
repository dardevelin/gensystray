#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# Writes the AUR package for gensystray 3 pre-releases into OUT: a PKGBUILD made from
# packaging/arch/PKGBUILD (another package name, provides and conflicts gensystray, the tag, and
# the checksum of the tag's source archive), gensystray.install, and .SRCINFO.
#   packaging/arch/aur.sh NAME TAG OUT        for example: gensystray-alpha v3.0.0-alpha.5 aur/
# Needs Arch's makepkg and updpkgsums (pacman-contrib), as a user that is not root; it downloads
# the tag's archive from GitHub. The AUR package `gensystray` (v2) is not made here.
set -eu
[ $# -eq 3 ] || { echo "usage: $0 NAME TAG OUT" >&2; exit 2; }
name=$1 tag=$2 out=$3
# Both go into the PKGBUILD, which makepkg runs as shell code: accept only their exact forms.
# (grep -x tests each line, so a value with a newline is refused first.)
matches() { case $1 in *"
"*) return 1 ;; esac; printf '%s\n' "$1" | grep -Eqx "$2"; }
matches "$name" 'gensystray-[a-z]+' ||
	{ echo "$0: NAME must be gensystray- and lowercase letters (the AUR's gensystray is v2)" >&2; exit 2; }
matches "$tag" 'v3\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?' ||
	{ echo "$0: TAG must be a v3 release tag, such as v3.0.0-alpha.5 or v3.1.0" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
# 3.0.0-alpha.5 -> 3.0.0alpha5: pacman's version may not contain '-'
pkgver=$(printf '%s\n' "${tag#v}" | sed 's/-\([a-z]*\)\./\1/')
mkdir -p "$out"
sed -e "s/^pkgname=gensystray\$/pkgname=$name/" \
	-e "s/^_tag=.*/_tag=$tag/" \
	-e "s/^pkgver=.*/pkgver=$pkgver/" \
	-e "s/^pkgrel=.*/pkgrel=1/" \
	-e "s/^license=\\(.*\\)\$/license=\\1\\nprovides=('gensystray')\\nconflicts=('gensystray')/" \
	-e 's|"\$srcdir/\$pkgname-|"$srcdir/gensystray-|' \
	-e '2,3c\
# gensystray 3 pre-releases (the AUR package gensystray is v2). Made from the repository'"'"'s\
# packaging/arch/PKGBUILD by packaging/arch/aur.sh; report problems on GitHub.' \
	"$here/PKGBUILD" >"$out/PKGBUILD"
cp "$here/gensystray.install" "$out/gensystray.install"
cd "$out"
grep -q "^pkgname=$name\$" PKGBUILD && grep -q "^provides=('gensystray')\$" PKGBUILD &&
	grep -q '"$srcdir/gensystray-' PKGBUILD || { echo "$0: PKGBUILD did not come out as expected" >&2; exit 1; }
updpkgsums
makepkg --printsrcinfo >.SRCINFO
echo "$out: $name $pkgver"
