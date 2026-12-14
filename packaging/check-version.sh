#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# Refuses a release whose files disagree with its tag:
#   packaging/check-version.sh TAG        for example: v3.0.0-alpha.5
# The tag must be a v3 release tag, Cargo.toml's version must be the tag without its v, and
# packaging/arch/PKGBUILD must name the tag and its pacman version; the release notes must exist.
# The release workflow runs it first, so a forgotten bump never ships the previous version.
set -eu
[ $# -eq 1 ] || { echo "usage: $0 TAG" >&2; exit 2; }
tag=$1
root=$(cd "$(dirname "$0")/.." && pwd)
case $tag in *"
"*) tag=bad ;; esac
printf '%s\n' "$tag" | grep -Eqx 'v3\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?' ||
	{ echo "$0: $tag is not a v3 release tag, such as v3.0.0-alpha.5 or v3.1.0" >&2; exit 1; }
version=${tag#v}
# 3.0.0-alpha.5 -> 3.0.0alpha5: pacman's version may not contain '-'
pkgver=$(printf '%s\n' "$version" | sed 's/-\([a-z]*\)\./\1/')
bad=0
check() { # what, found, wanted
	[ "$2" = "$3" ] || { echo "$0: $1 is '$2', the tag wants '$3'" >&2; bad=1; }
}
check "Cargo.toml version" "$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)" "$version"
check "PKGBUILD _tag" "$(sed -n 's/^_tag=//p' "$root/packaging/arch/PKGBUILD")" "$tag"
check "PKGBUILD pkgver" "$(sed -n 's/^pkgver=//p' "$root/packaging/arch/PKGBUILD")" "$pkgver"
[ -f "$root/docs/release-notes/$tag.md" ] ||
	{ echo "$0: docs/release-notes/$tag.md is missing" >&2; bad=1; }
[ $bad -eq 0 ] || exit 1
echo "$tag: Cargo.toml, PKGBUILD and the release notes agree"
