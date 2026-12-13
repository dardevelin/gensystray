#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# Tests packaging/macos/app.sh with fake tools: nothing is built, signed, uploaded or notarized,
# and no Apple service is contacted (PATH holds only the fakes and a few file tools).
#   packaging/macos/tests/app_test.sh           all cases
#   packaging/macos/tests/app_test.sh p1        one case: p1 p2 p3-short p3-build p5 untracked
#                                               unknown outside
set -eu

if [ "$#" -eq 0 ]; then
	status=0
	for test in p1 p2 p3-short p3-build p5 untracked unknown outside; do
		if sh "$0" "$test"; then echo "ok   $test"; else status=1; fi
	done
	exit "$status"
fi

root=$(cd "$(dirname "$0")/../../.." && pwd)
fail() {
	echo "FAIL $1" >&2
	exit 1
}

# P5: the release notes say how to move from v2 without running both.
prove_p5_v2_migration_steps() {
	notes=$root/docs/release-notes/v3.0.0-alpha.2.md
	paragraph=$(sed -n '/^macOS:/,/^$/p' "$notes" | tr '\n' ' ')
	[ -n "$paragraph" ] || fail "missing macOS migration paragraph"
	printf '%s\n' "$paragraph" | grep -Eiq '(quit|stop|close) [^.]{0,60}(v2|version 2|old app)' || fail "notes: quit v2"
	printf '%s\n' "$paragraph" | grep -Eiq '(remove|delete) [^.]{0,80}login items?' || fail "notes: remove its Login Item"
}

if [ "$1" = p5 ]; then
	prove_p5_v2_migration_steps
	exit 0
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/gensystray-app-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p bin packaging/macos assets/v3/app
cp "$root/packaging/macos/app.sh" packaging/macos/
touch LICENSE assets/v3/app/gensystray.icns
unset CARGO_TARGET_DIR
export HOME="$work" TMPDIR="$work"

for tool in basename cat cp dirname grep head mkdir mktemp mv rm sed sort tar tee tr; do
	ln -s "$(command -v "$tool")" "bin/$tool"
done
cat >bin/stub <<'STUB'
#!/bin/sh
set -eu
case ${0##*/} in
rustup) printf '%s\n' aarch64-apple-darwin x86_64-apple-darwin ;;
cargo)
	base=${CARGO_TARGET_DIR:-$PWD/target}
	while [ "$#" -gt 0 ]; do
		case $1 in
		--target) target=$2; shift ;;
		--target-dir) base=$2; shift ;;
		esac
		shift
	done
	mkdir -p "$base/$target/release"
	echo "fresh $target" >"$base/$target/release/gensystray"
	;;
lipo)
	case $1 in
	-create) output=$3; shift 3; cat "$@" >"$output" ;;
	-archs) echo 'arm64 x86_64' ;;
	*) exit 2 ;;
	esac
	;;
codesign)
	# a valid signature for the required bundle ID and team
	[ "$1" = --verify ] || exit 2
	for last; do :; done
	grep -q '<string>com.dbrasdasilva.gensystray</string>' "$last/Contents/Info.plist"
	;;
ditto)
	case $1 in
	-c) for last; do :; done
		src=$(eval "echo \"\${$(($# - 1))}\"")
		(cd "$(dirname "$src")" && tar cf "$last" "$(basename "$src")") ;;
	-x) tar xf "$3" -C "$4" ;;
	*) cp -R "$1" "$2" ;;
	esac
	;;
xcrun)
	case "$1 $2" in
	'notarytool history' | 'stapler staple' | 'stapler validate') ;;
	'notarytool submit') mkdir -p "$HOME/submitted" && tar xf "$3" -C "$HOME/submitted"; echo 'status: Accepted' ;;
	*) exit 2 ;;
	esac
	;;
plutil) [ "$1" = -lint ] && [ -s "$2" ] ;;
spctl) [ "$1" = --assess ] ;;
shasum) echo "fake  $3" ;;
*) exit 2 ;;
esac
STUB
# A fake git: one commit, tracked files unchanged; $HOME/untracked lists the files git does not
# track, and `status -- PATHS` lists those under PATHS, as git does.
cat >bin/fakegit <<'GIT'
#!/bin/sh
set -eu
[ "${1:-}" = -C ] && shift 2
case ${1:-} in
rev-parse) echo 0123456789ab ;;
diff) exit 0 ;;
status)
	while [ "$#" -gt 0 ] && [ "$1" != -- ]; do shift; done
	[ "$#" -gt 0 ] && shift
	[ -s "$HOME/untracked" ] || exit 0
	while read -r f; do
		if [ "$#" -eq 0 ]; then echo "?? $f"; continue; fi
		for spec; do
			case $f in "$spec" | "$spec"/*) echo "?? $f"; break ;; esac
		done
	done <"$HOME/untracked"
	;;
*) exit 2 ;;
esac
GIT
chmod +x bin/stub bin/fakegit
for tool in rustup cargo lipo codesign ditto xcrun plutil spctl shasum security; do
	ln -s stub "bin/$tool"
done
ln -s fakegit bin/git
export PATH="$work/bin"
app=dist/GenSysTray.app/Contents
plist=$app/Info.plist
current=3.0.0-alpha.2

manifest() {
	printf '[workspace.package]\nversion = "%s"\n' "$1" >Cargo.toml
}

build() {
	manifest "$1"
	/bin/sh packaging/macos/app.sh build >/dev/null
}

value() {
	result=$(sed -n "s|.*<key>$1</key> *<string>\([^<]*\)</string>.*|\1|p" "$2")
	[ -n "$result" ] || fail "missing $1 in $2"
	echo "$result"
}

# P1: notarize refuses an app built for another version, before anything is uploaded.
prove_p1_reject_stale_app() {
	build "$current"
	/bin/sh packaging/macos/app.sh notarize >/dev/null
	zip=dist/GenSysTray-$current-macos.zip
	[ -s "$zip" ] || fail "no zip for a matching build"
	[ "$(value GenSysTrayVersion submitted/GenSysTray.app/Contents/Info.plist)" = "$current" ] || fail "uploaded the wrong app"
	rm -rf submitted "$zip" "$zip.sha256"
	build 2.6.0
	manifest "$current"
	if /bin/sh packaging/macos/app.sh notarize >/dev/null 2>&1; then fail "notarized a 2.6.0 app as $current"; fi
	[ ! -e submitted ] || fail "uploaded a stale app"
	[ ! -e "$zip" ] || fail "wrote $zip from a stale app"
	! ls -d dist/notarize.* >/dev/null 2>&1 || fail "left a staging folder"
}

# P2: lipo combines what this build wrote, wherever cargo builds.
prove_p2_use_cargo_target_dir() {
	export CARGO_TARGET_DIR="$work/fresh"
	for target in aarch64-apple-darwin x86_64-apple-darwin; do
		mkdir -p "target/$target/release"
		echo "stale $target" >"target/$target/release/gensystray"
	done
	build "$current"
	expected=$(printf 'fresh %s\n' aarch64-apple-darwin x86_64-apple-darwin)
	[ "$(sort "$app/MacOS/gensystray")" = "$expected" ] || fail "lipo did not read CARGO_TARGET_DIR"
}

# P3: CFBundleShortVersionString is x.y.z.
prove_p3_numeric_short_version() {
	build "$current"
	[ "$(value CFBundleShortVersionString "$plist")" = 3.0.0 ] || fail "short version $(value CFBundleShortVersionString "$plist")"
	[ "$(value GenSysTrayVersion "$plist")" = "$current" ] || fail "full version not kept"
}

# P3: CFBundleVersion grows with every release, prereleases included.
prove_p3_distinct_prerelease_builds() {
	last=0
	for v in 3.0.0-alpha.1 3.0.0-alpha.2 3.0.0-beta.1 3.0.0-rc.1 3.0.0 3.0.1-alpha.1 3.0.1; do
		build "$v"
		b=$(value CFBundleVersion "$plist")
		case $b in 3.0.*) ;; *) fail "$v: build $b" ;; esac
		n=${b#3.0.}
		[ "$n" -gt "$last" ] || fail "$v: build $b is not above the previous one"
		last=$n
	done
	manifest 3.0.0-dev
	if /bin/sh packaging/macos/app.sh build >/dev/null 2>&1; then fail "built an unsupported version"; fi
}

zip=dist/GenSysTray-$current-macos.zip

# Seventh review, finding 12: an untracked build input (build.rs, .cargo/config.toml) makes the
# source dirty, so notarize refuses it before anything is uploaded.
prove_untracked() {
	printf '%s\n' crates/gensystray/build.rs .cargo/config.toml >untracked
	build "$current"
	if /bin/sh packaging/macos/app.sh notarize >/dev/null 2>&1; then fail "notarized a build with untracked build inputs"; fi
	[ ! -e submitted ] || fail "uploaded a build with untracked build inputs"
}

# Without git the revision is unknown, and an unknown build is bound to no source.
prove_unknown() {
	rm bin/git
	build "$current"
	[ "$(value GenSysTrayRevision "$plist")" = unknown ] || fail "expected the revision 'unknown' without git"
	if /bin/sh packaging/macos/app.sh notarize >/dev/null 2>&1; then fail "notarized a build with revision 'unknown'"; fi
	[ ! -e submitted ] || fail "uploaded a build with revision 'unknown'"
}

# An untracked file outside the build inputs (a personal CLAUDE.md, notes) does not block a release.
prove_outside() {
	printf '%s\n' CLAUDE.md notes/todo.md >untracked
	build "$current"
	/bin/sh packaging/macos/app.sh notarize >/dev/null || fail "refused a release because of an untracked file outside the build inputs"
	[ -s "$zip" ] || fail "no zip"
}

case $1 in
untracked) prove_untracked ;;
unknown) prove_unknown ;;
outside) prove_outside ;;
p1) prove_p1_reject_stale_app ;;
p2) prove_p2_use_cargo_target_dir ;;
p3-short) prove_p3_numeric_short_version ;;
p3-build) prove_p3_distinct_prerelease_builds ;;
*) fail "unknown test $1" ;;
esac
