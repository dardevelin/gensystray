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
	best= best_end=0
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
	export MACOSX_DEPLOYMENT_TARGET=$MIN_MACOS
	for t in aarch64-apple-darwin x86_64-apple-darwin; do
		rustup target list --installed | grep -qx "$t" || die "missing Rust target $t: rustup target add $t"
		cargo build --locked --release -p gensystray --target "$t" --manifest-path "$ROOT/Cargo.toml"
	done
	rm -rf "$APP"
	mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
	lipo -create -output "$APP/Contents/MacOS/gensystray" \
		"$ROOT/target/aarch64-apple-darwin/release/gensystray" \
		"$ROOT/target/x86_64-apple-darwin/release/gensystray"
	cp "$ROOT/assets/v3/app/gensystray.icns" "$APP/Contents/Resources/gensystray.icns"
	cp "$ROOT/LICENSE" "$APP/Contents/Resources/LICENSE"
	short=${VERSION%%-*}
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
	<key>CFBundleShortVersionString</key> <string>$VERSION</string>
	<key>CFBundleVersion</key>            <string>$short</string>
	<key>CFBundleInfoDictionaryVersion</key> <string>6.0</string>
	<key>LSMinimumSystemVersion</key>     <string>$MIN_MACOS</string>
	<key>LSUIElement</key>                <true/>
	<key>NSHighResolutionCapable</key>    <true/>
	<key>NSHumanReadableCopyright</key>   <string>Copyright (C) 2016 - 2026 Darcy Bras da Silva. GPL-3.0-only.</string>
</dict>
</plist>
EOF
	plutil -lint "$APP/Contents/Info.plist" >/dev/null
	echo "built $APP ($VERSION, $(lipo -archs "$APP/Contents/MacOS/gensystray"))"
}

cmd_sign() {
	[ -d "$APP" ] || die "no $APP: run build first"
	id=$(identity "Developer ID Application") || die "no Developer ID Application certificate for team $TEAM"
	# no entitlements: gensystray needs none under the hardened runtime
	codesign --force --options runtime --timestamp --sign "$id" "$APP"
	codesign --verify --deep --strict "$APP"
	codesign --verify -R="$REQ" "$APP"
	echo "signed $APP with $id"
}

cmd_notarize() {
	[ -d "$APP" ] || die "no $APP: run build and sign first"
	profile_works || die "notary profile $PROFILE does not work: the owner runs packaging/macos/app.sh setup"
	codesign --verify -R="$REQ" "$APP" || die "$APP is not signed for $BUNDLE_ID: run sign first"
	upload=$DIST/$APP_NAME-upload.zip
	zip=$DIST/$APP_NAME-$VERSION-macos.zip
	rm -f "$upload" "$zip" "$zip.sha256"
	# without --norsrc --noextattr, com.apple.provenance becomes ._* files that break the signature
	ditto -c -k --norsrc --noextattr --keepParent "$APP" "$upload"
	xcrun notarytool submit "$upload" --keychain-profile "$PROFILE" --wait | tee "$DIST/notary.log"
	grep -q "status: Accepted" "$DIST/notary.log" || die "notarization was not accepted; see $DIST/notary.log and: xcrun notarytool log <id> --keychain-profile $PROFILE"
	xcrun stapler staple "$APP"
	spctl --assess --type execute --verbose=2 "$APP"
	ditto -c -k --norsrc --noextattr --keepParent "$APP" "$zip"
	(cd "$DIST" && shasum -a 256 "$(basename "$zip")" >"$(basename "$zip").sha256")
	rm -f "$upload"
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
