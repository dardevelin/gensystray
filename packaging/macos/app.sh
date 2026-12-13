#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# GenSysTray.app for macOS: build, sign, notarize. See packaging/macos/README.md.
#
#   packaging/macos/app.sh setup      enrol the notary profile (owner only, interactive)
#   packaging/macos/app.sh doctor     report identities and whether the profile works
#   packaging/macos/app.sh build      universal (arm64 + x86_64) GenSysTray.app in dist/
#   packaging/macos/app.sh sign       sign it with Developer ID (hardened runtime, timestamp)
#   packaging/macos/app.sh notarize   submit to Apple, staple, zip + .sha256 (uploads to Apple)
#
# build and sign never leave the machine. notarize uploads the app to Apple.
set -eu

TEAM=4B2J377Y8K
BUNDLE_ID=com.dbrasdasilva.gensystray
APP_NAME=GenSysTray
PROFILE=${GENSYSTRAY_NOTARY_PROFILE:-gensystray-notarize-msign}
MIN_MACOS=11.0

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
DIST=$ROOT/dist
APP=$DIST/$APP_NAME.app
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)
# where cargo builds; passed to cargo explicitly, so lipo reads what this build wrote
TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/target}
REQ="identifier \"$BUNDLE_ID\" and anchor apple generic and certificate leaf[subject.OU] = \"$TEAM\""

die() {
	echo "app.sh: $*" >&2
	exit 1
}

# SHA-1 of the team's valid certificate of kind $1 that expires last (renewals leave duplicates).
identity() {
	kind=$1
	# certificate names may hold non-ASCII letters, which sed rejects in a UTF-8 locale
	LC_ALL=C
	export LC_ALL
	# -1: a certificate whose end date cannot be read still counts
	best= best_end=-1
	for hash in $(security find-identity -v -p codesigning | sed -n "s/.*) \([0-9A-F]\{40\}\) \"$kind: .*($TEAM)\"/\1/p"); do
		end=$(security find-certificate -a -Z -p -c "$kind" | awk -v h="$hash" '
			/^SHA-1 hash:/ { keep = ($3 == h) }
			keep { print }
			/END CERTIFICATE/ { keep = 0 }' | openssl x509 -noout -enddate 2>/dev/null | sed 's/notAfter=//')
		[ -n "$end" ] || continue
		secs=$(/bin/date -j -f "%b %e %T %Y %Z" "$end" +%s 2>/dev/null || echo 0)
		if [ "$secs" -gt "$best_end" ]; then
			best=$hash best_end=$secs
		fi
	done
	[ -n "$best" ] || return 1
	echo "$best"
}

# Paths whose untracked files change what cargo builds (an untracked build.rs, .cargo/config.toml).
BUILD_INPUTS="crates Cargo.toml Cargo.lock .cargo assets packaging build.rs rust-toolchain rust-toolchain.toml"

# The source revision: 12 hex digits, "-dirty" with a change to a tracked file or an untracked file
# among the build inputs, "unknown" without git.
revision() {
	rev=$(git -C "$ROOT" rev-parse --short=12 HEAD 2>/dev/null) || {
		echo unknown
		return
	}
	# shellcheck disable=SC2086 # BUILD_INPUTS is a list of paths
	if ! git -C "$ROOT" diff --quiet HEAD 2>/dev/null ||
		[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=all -- $BUILD_INPUTS 2>/dev/null)" ]; then
		rev=$rev-dirty
	fi
	echo "$rev"
}

# Apple versions for a SemVer $1. CFBundleShortVersionString takes three numbers: x.y.z.
# CFBundleVersion must grow with every release, prereleases included, so its last number encodes
# patch, stage and prerelease number: 3.0.0-alpha.2 -> 3.0.102, -beta.1 -> 3.0.201,
# -rc.1 -> 3.0.301, 3.0.0 -> 3.0.900, 3.0.1-alpha.1 -> 3.0.1101.
apple_versions() {
	core=${1%%-*}
	pre=
	case $1 in *-*) pre=${1#*-} ;; esac
	major=${core%%.*} rest=${core#*.}
	minor=${rest%%.*} patch=${rest#*.}
	case $pre in
	'') stage=9 n=0 ;;
	alpha.*) stage=1 n=${pre#alpha.} ;;
	beta.*) stage=2 n=${pre#beta.} ;;
	rc.*) stage=3 n=${pre#rc.} ;;
	*) return 1 ;;
	esac
	for part in "$major" "$minor" "$patch" "$n"; do
		case $part in '' | *[!0-9]*) return 1 ;; esac
	done
	[ "$n" -lt 100 ] || return 1
	echo "$core $major.$minor.$((patch * 1000 + stage * 100 + n))"
}

# The value of key $1 in plist $2 (one <key>…</key> <string>…</string> per line, as build writes).
plist_value() {
	sed -n "s|.*<key>$1</key> *<string>\([^<]*\)</string>.*|\1|p" "$2"
}

# Checks that the app at $1 is a build of this source, at this version, for both architectures.
check_app() {
	plist=$1/Contents/Info.plist
	built=$(plist_value GenSysTrayVersion "$plist")
	[ "$built" = "$VERSION" ] || die "$1 is version ${built:-unknown}, but Cargo.toml says $VERSION: run build again"
	rev=$(plist_value GenSysTrayRevision "$plist")
	now=$(revision)
	[ "$rev" = "$now" ] || die "$1 was built from ${rev:-an unknown revision}, but the source is at $now: run build again"
	archs=$(lipo -archs "$1/Contents/MacOS/gensystray")
	for arch in arm64 x86_64; do
		case " $archs " in *" $arch "*) ;; *) die "$1 is not universal ($archs)" ;; esac
	done
}

# check_app, and the source is a known commit with no uncommitted changes: what is signed or
# uploaded can be rebuilt from it.
check_release() {
	check_app "$1"
	case $(revision) in
	unknown) die "no git revision for $ROOT: a release must be built from a git checkout" ;;
	*-dirty) die "the source has uncommitted or untracked changes among the build inputs: commit them (or remove them), then build again" ;;
	esac
}

profile_works() {
	xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null 2>&1
}

cmd_setup() {
	[ -t 0 ] || die "setup asks for the Apple ID and the app-specific password: run it in a terminal"
	echo "Identities of team $TEAM:"
	identity "Developer ID Application" >/dev/null || die "no Developer ID Application certificate for team $TEAM in the keychain"
	echo "  Developer ID Application $(identity "Developer ID Application")"
	if profile_works; then
		echo "Notary profile $PROFILE: ok, nothing to do"
		return
	fi
	printf 'Apple ID for notarization: '
	read -r apple_id
	echo "notarytool asks for the app-specific password named \"$APP_NAME notary\" (input hidden)."
	xcrun notarytool store-credentials "$PROFILE" --apple-id "$apple_id" --team-id "$TEAM"
}

cmd_doctor() {
	ok=0
	if id=$(identity "Developer ID Application"); then
		echo "ok       Developer ID Application $id"
	else
		echo "MISSING  Developer ID Application certificate of team $TEAM"
		ok=1
	fi
	if profile_works; then
		echo "ok       notary profile $PROFILE"
	else
		echo "MISSING  notary profile $PROFILE: the owner runs packaging/macos/app.sh setup in a terminal"
		ok=1
	fi
	return $ok
}

cmd_build() {
	[ -n "$VERSION" ] || die "cannot read the version from Cargo.toml"
	versions=$(apple_versions "$VERSION") || die "version $VERSION is not x.y.z, x.y.z-alpha.N, -beta.N or -rc.N (N < 100)"
	short=${versions% *} build=${versions#* }
	rev=$(revision)
	export MACOSX_DEPLOYMENT_TARGET=$MIN_MACOS
	for t in aarch64-apple-darwin x86_64-apple-darwin; do
		rustup target list --installed | grep -qx "$t" || die "missing Rust target $t: rustup target add $t"
		rm -f "$TARGET_DIR/$t/release/gensystray"
		cargo build --locked --release -p gensystray --target "$t" --target-dir "$TARGET_DIR" --manifest-path "$ROOT/Cargo.toml"
		[ -f "$TARGET_DIR/$t/release/gensystray" ] || die "cargo did not build $TARGET_DIR/$t/release/gensystray"
	done
	rm -rf "$APP"
	mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
	lipo -create -output "$APP/Contents/MacOS/gensystray" \
		"$TARGET_DIR/aarch64-apple-darwin/release/gensystray" \
		"$TARGET_DIR/x86_64-apple-darwin/release/gensystray"
	cp "$ROOT/assets/v3/app/gensystray.icns" "$APP/Contents/Resources/gensystray.icns"
	cp "$ROOT/LICENSE" "$APP/Contents/Resources/LICENSE"
	cat >"$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>         <string>$BUNDLE_ID</string>
	<key>CFBundleName</key>               <string>$APP_NAME</string>
	<key>CFBundleDisplayName</key>        <string>$APP_NAME</string>
	<key>CFBundleExecutable</key>         <string>gensystray</string>
	<key>CFBundleIconFile</key>           <string>gensystray</string>
	<key>CFBundlePackageType</key>        <string>APPL</string>
	<key>CFBundleShortVersionString</key> <string>$short</string>
	<key>CFBundleVersion</key>            <string>$build</string>
	<key>GenSysTrayVersion</key>          <string>$VERSION</string>
	<key>GenSysTrayRevision</key>         <string>$rev</string>
	<key>CFBundleInfoDictionaryVersion</key> <string>6.0</string>
	<key>LSMinimumSystemVersion</key>     <string>$MIN_MACOS</string>
	<key>LSUIElement</key>                <true/>
	<key>NSHighResolutionCapable</key>    <true/>
	<key>NSHumanReadableCopyright</key>   <string>Copyright (C) 2016 - 2026 Darcy Bras da Silva. GPL-3.0-only.</string>
</dict>
</plist>
EOF
	plutil -lint "$APP/Contents/Info.plist" >/dev/null
	check_app "$APP"
	echo "built $APP ($VERSION, build $build, revision $rev, $(lipo -archs "$APP/Contents/MacOS/gensystray"))"
}

cmd_sign() {
	[ -d "$APP" ] || die "no $APP: run build first"
	check_release "$APP"
	id=$(identity "Developer ID Application") || die "no Developer ID Application certificate for team $TEAM"
	# no entitlements: gensystray needs none under the hardened runtime
	codesign --force --options runtime --timestamp --sign "$id" "$APP"
	codesign --verify --deep --strict "$APP"
	codesign --verify -R="$REQ" "$APP"
	echo "signed $APP with $id"
}

cmd_notarize() {
	[ -d "$APP" ] || die "no $APP: run build and sign first"
	# before anything is uploaded: this source, this version, signed for this bundle ID
	check_release "$APP"
	codesign --verify -R="$REQ" "$APP" || die "$APP is not signed for $BUNDLE_ID: run sign first"
	profile_works || die "notary profile $PROFILE does not work: the owner runs packaging/macos/app.sh setup"
	zip=$DIST/$APP_NAME-$VERSION-macos.zip
	rm -f "$zip" "$zip.sha256"
	# one private copy from upload to zip, so nothing changes the app in between
	stage=$(mktemp -d "$DIST/notarize.XXXXXX")
	trap 'rm -rf "$stage"' EXIT
	mkdir "$stage/app" "$stage/check"
	ditto "$APP" "$stage/app/$APP_NAME.app"
	staged=$stage/app/$APP_NAME.app
	check_release "$staged"
	codesign --verify --deep --strict -R="$REQ" "$staged"
	# without --norsrc --noextattr, com.apple.provenance becomes ._* files that break the signature
	ditto -c -k --norsrc --noextattr --keepParent "$staged" "$stage/upload.zip"
	xcrun notarytool submit "$stage/upload.zip" --keychain-profile "$PROFILE" --wait | tee "$DIST/notary.log"
	grep -q "status: Accepted" "$DIST/notary.log" || die "notarization was not accepted; see $DIST/notary.log and: xcrun notarytool log <id> --keychain-profile $PROFILE"
	xcrun stapler staple "$staged"
	spctl --assess --type execute --verbose=2 "$staged"
	ditto -c -k --norsrc --noextattr --keepParent "$staged" "$stage/release.zip"
	# check what ships: the zip, unpacked
	ditto -x -k "$stage/release.zip" "$stage/check"
	shipped=$stage/check/$APP_NAME.app
	check_release "$shipped"
	codesign --verify --deep --strict -R="$REQ" "$shipped"
	xcrun stapler validate "$shipped"
	spctl --assess --type execute --verbose=2 "$shipped"
	mv "$stage/release.zip" "$zip"
	(cd "$DIST" && shasum -a 256 "$(basename "$zip")" >"$(basename "$zip").sha256")
	echo "notarized $zip"
}

case ${1:-} in
setup) cmd_setup ;;
doctor) cmd_doctor ;;
build) cmd_build ;;
sign) cmd_sign ;;
notarize) cmd_notarize ;;
*) sed -n '5,13p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
