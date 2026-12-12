#!/bin/sh
# build assets/v3 from gen_v3.py: PNGs, icns, preview.png
set -e
G=$(cd "$(dirname "$0")" && pwd)
D=$(cd "$G/.." && pwd)
W=${TMPDIR:-/tmp}/gensystray-icons.$$
rm -rf "$W"; mkdir -p "$W" "$D/app" "$D/tray/macos" "$D/tray/linux"
python3 "$G/gen_v3.py" "$D" "$W"

# ---- app icon: hinted sources for 16 and 32, the full design from 64 up
rsvg-convert -w 16 -h 16 "$W/app-16.svg" -o "$D/app/gensystray-16.png"
rsvg-convert -w 32 -h 32 "$W/app-32.svg" -o "$D/app/gensystray-32.png"
for s in 64 128 256 512 1024; do
	rsvg-convert -w $s -h $s "$D/app/gensystray.svg" -o "$D/app/gensystray-$s.png"
done
I="$W/gensystray.iconset"; mkdir -p "$I"
cp "$D/app/gensystray-16.png" "$I/icon_16x16.png"
cp "$D/app/gensystray-32.png" "$I/icon_16x16@2x.png"
cp "$D/app/gensystray-32.png" "$I/icon_32x32.png"
cp "$D/app/gensystray-64.png" "$I/icon_32x32@2x.png"
cp "$D/app/gensystray-128.png" "$I/icon_128x128.png"
cp "$D/app/gensystray-256.png" "$I/icon_128x128@2x.png"
cp "$D/app/gensystray-256.png" "$I/icon_256x256.png"
cp "$D/app/gensystray-512.png" "$I/icon_256x256@2x.png"
cp "$D/app/gensystray-512.png" "$I/icon_512x512.png"
cp "$D/app/gensystray-1024.png" "$I/icon_512x512@2x.png"
iconutil -c icns "$I" -o "$D/app/gensystray.icns"

# ---- macOS template images: black + alpha, saved as grey+alpha PNG
tpl() { rsvg-convert -w $2 -h $2 "$1" | magick - -colorspace gray -define png:color-type=4 "$3"; }
tpl "$D/tray/macos/trayTemplate.svg" 22 "$D/tray/macos/trayTemplate.png"
tpl "$W/tpl-44.svg" 44 "$D/tray/macos/trayTemplate@2x.png"
tpl "$D/tray/macos/trayErrorTemplate.svg" 22 "$D/tray/macos/trayErrorTemplate.png"
tpl "$W/tpl-err-44.svg" 44 "$D/tray/macos/trayErrorTemplate@2x.png"

# ---- Linux colour tray: native 16 / 22 / 24, 32 = 16 at 2x, 48 = 24 at 2x
for v in "" "-err"; do
	n=gensystray-tray; [ -n "$v" ] && n=gensystray-tray-error
	rsvg-convert -w 16 -h 16 "$W/col$v-16.svg" -o "$D/tray/linux/$n-16.png"
	rsvg-convert -w 22 -h 22 "$W/col$v-22.svg" -o "$D/tray/linux/$n-22.png"
	rsvg-convert -w 24 -h 24 "$W/col$v-24.svg" -o "$D/tray/linux/$n-24.png"
	rsvg-convert -w 32 -h 32 "$W/col$v-16.svg" -o "$D/tray/linux/$n-32.png"
	rsvg-convert -w 48 -h 48 "$W/col$v-24.svg" -o "$D/tray/linux/$n-48.png"
done

python3 "$G/preview_v3.py" "$D" "$W"
rm -rf "$W"
echo done
