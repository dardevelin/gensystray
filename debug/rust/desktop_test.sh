#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# Inside the desktop container (see desktop.sh): gensystray with a real tray host on Xvfb.
#   desktop_test.sh i3     i3 with i3bar: the XEmbed path, chosen by --backend auto
#   desktop_test.sh kde    KDE Plasma's system tray (plasmashell): the StatusNotifierItem path,
#                          with gensystray's own menu (the popup) at the click
#   desktop_test.sh sway   sway with waybar's tray, on a headless Wayland screen: the
#                          StatusNotifierItem path, with the popup on a layer-shell surface
#   desktop_test.sh v2-i3  the same cases with gensystray 2 (built in /v2/src) on i3, as a baseline:
#                          v2 opens its menu with a right click and sets no GST_INSTANCE
# Every click is a real pointer click: with xdotool on X11; on sway through a VNC client
# (vncdotool) connected to wayvnc, whose virtual pointer is the seat's only pointer. Icons are
# solid colours, so a screenshot finds them in the bar; a menu is the window that became visible
# after the click (on sway, where the screen changed).
# Screenshots go to /out as <desktop>_<case>_<what>.png. Exit status 1 if any check failed.
#
# Cases:
#   1   one config, one icon: the menu opens, an entry runs its command, so does its key
#       (`key = "t"`, not in v2) while another window has the keyboard, Exit ends gensystray
#   3a  one config with two instances: two icons, each menu runs its own command
#       (GST_INSTANCE), Exit closes one instance, the last Exit ends gensystray
#   3b  two configs, two gensystray processes: both icons work; Exit in one leaves the other
#       running, with its live command and a command it started
#   4   a chart drawn as the tray icon from a stream's lines (not in v2): two series stacked, 30
#       in green under 70 in blue; the icon shows them in that order and about that size; the
#       menu opens; the stream turns to 70 30 and, with the menu still open, the icon follows
#       and so does the chart in the menu; a click on that chart runs the item; Exit stops the stream
#   5   a picture as the icon: four coloured quarters (red, green / blue, yellow) are each in
#       their place after the tray scaled the picture down
#   6   KDE and sway: `popup = false` keeps the desktop's own menu (text only), and it works
set -u
# no request to GitHub from a test run
export GENSYSTRAY_NO_UPDATE_CHECK=1
desk=${1:?usage: desktop_test.sh i3|kde|sway|v2-i3 [showcase]}
# showcase: the chart demos of showcase.sh, for screenshots, on a taller screen; no checks
MODE=${2:-test}
BIN=${GST_BIN:-/target/debug}
V2= BTN=1 host=$desk
[ "$desk" = v2-i3 ] && V2=1 BTN=3 host=i3
RED='rgb(255,0,0)' BLUE='rgb(0,0,255)' GREEN='rgb(0,255,0)' YELLOW='rgb(255,255,0)'
M=/tmp/marker
failed=0

if [ -z "${GST_IN_SESSION:-}" ]; then
	export GST_IN_SESSION=1 XDG_RUNTIME_DIR=/tmp/xdg LANG=C.UTF-8
	mkdir -p -m700 /tmp/xdg
	xvfb=
	# the screen: wide enough for KDE's panel, tall enough for the showcase's menus
	case $host/$MODE in
	*/showcase) export SW=1280 SH=900 ;;
	kde/*) export SW=1280 SH=720 ;;
	*) export SW=1024 SH=400 ;;
	esac
	case $host in
	i3) export DISPLAY=:99; Xvfb :99 -screen 0 "${SW}x${SH}x24" -nolisten tcp >/dev/null 2>&1 & xvfb=$! ;;
	kde) export DISPLAY=:99; Xvfb :99 -screen 0 "${SW}x${SH}x24" +extension GLX -nolisten tcp >/dev/null 2>&1 & xvfb=$! ;;
	# sway draws on a headless screen of its own; no input devices: wayvnc adds a pointer
	sway) export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman XDG_SESSION_TYPE=wayland ;;
	*) echo "unknown desktop $desk"; exit 2 ;;
	esac
	sleep 1
	# a session bus, as in a login; on i3 nobody provides a StatusNotifierWatcher on it
	dbus-run-session -- "$0" "$@"
	status=$?
	[ -n "$xvfb" ] && kill "$xvfb" 2>/dev/null
	exit $status
fi

trap 'kill $(jobs -p) 2>/dev/null; pkill -f "sleep 8[0-9][0-9]" 2>/dev/null' EXIT

say() { printf '\n--- %s\n' "$*"; }
check() { # check "what" test-args...
	what=$1; shift
	if "$@"; then echo "PASS  $what"; else echo "FAIL  $what"; failed=1; fi
}
# screen FILE: a screenshot of the whole screen
screen() { if [ "$host" = sway ]; then grim "$1"; else import -window root "$1"; fi; }
shot() { screen "/out/${desk}_$1.png"; }
# click_at X Y [BUTTON]
click_at() {
	if [ "$host" = sway ]; then
		vncdo -s 127.0.0.1::5900 move "$1" "$2" click "${3:-1}"
	else
		xdotool mousemove "$1" "$2" click "${3:-1}"
	fi
}
# keys KEY...: presses each key, in turn (xdotool names: Up, Return)
keys() {
	if [ "$host" = sway ]; then
		# each vncdo is a new VNC client, and wayvnc a new keyboard for it: a key sent at once is
		# lost before sway has set the keyboard up
		for k; do
			vncdo -s 127.0.0.1::5900 pause 0.5 key "$(echo "$k" | sed 's/^Return$/enter/' | tr 'A-Z' 'a-z')"
		done
	else
		xdotool key "$@"
	fi
}

# centre of the region painted in colour $1, as "X Y"; fails when it is not on screen
find_color() {
	screen /tmp/screen.png
	# shellcheck disable=SC2046
	set -- $(magick /tmp/screen.png -fill black +opaque "$1" -fill white -opaque "$1" -trim \
		-format '%w %h %X %Y' info: 2>/dev/null)
	# a small icon's quarter can be 5 pixels wide
	[ "${1:-0}" -ge 4 ] || return 1
	echo "$(( ${3#+} + $1 / 2 )) $(( ${4#+} + $2 / 2 ))"
}
wait_color() { # wait_color COLOUR SECONDS
	n=0
	while [ $n -lt $(( $2 * 4 )) ]; do find_color "$1" >/dev/null && return 0; sleep 0.25; n=$((n + 1)); done
	return 1
}
gone_color() { # gone_color COLOUR SECONDS
	n=0
	while [ $n -lt $(( $2 * 4 )) ]; do find_color "$1" >/dev/null || return 0; sleep 0.25; n=$((n + 1)); done
	return 1
}
visible() { xdotool search --onlyvisible --name '' 2>/dev/null | sort; }

# open_menu COLOUR: clicks the icon, sets MX MY MW MH to the menu that appeared
open_menu() {
	[ "$host" = sway ] && { open_menu_wayland "$1"; return; }
	before=$(visible)
	at=$(find_color "$1") || return 1
	# shellcheck disable=SC2086
	set -- $at
	click_at "$1" "$2" $BTN
	sleep 1.5
	for w in $(visible); do
		echo "$before" | grep -qx "$w" && continue
		eval "$(xdotool getwindowgeometry --shell "$w")"
		[ "$HEIGHT" -gt 20 ] || continue
		MX=$X MY=$Y MW=$WIDTH MH=$HEIGHT
		return 0
	done
	return 1
}
# open_menu_wayland COLOUR: open_menu where windows cannot be listed: the menu is where the
# screen changed after the click
open_menu_wayland() {
	at=$(find_color "$1") || return 1
	cp /tmp/screen.png /tmp/before.png
	# shellcheck disable=SC2086
	set -- $at
	click_at "$1" "$2" $BTN
	sleep 1.5
	screen /tmp/after.png
	# shellcheck disable=SC2046
	set -- $(magick /tmp/before.png /tmp/after.png -compose difference -composite -threshold 0 -trim \
		-format '%w %h %X %Y' info: 2>/dev/null)
	[ "${2:-0}" -gt 20 ] || return 1
	MX=${3#+} MY=${4#+} MW=$1 MH=$2
}
# click_last: clicks the last entry of the open menu (Exit), whatever the rows above it
click_last() {
	click_at $(( MX + MW / 2 )) $(( MY + MH - 16 ))
	sleep 1
}
# click_item INDEX COUNT: clicks entry INDEX (from 0) of the open menu of COUNT equal rows
click_item() {
	h=$(( (MH - 8) / $2 ))
	click_at $(( MX + MW / 2 )) $(( MY + 4 + h * $1 + h / 2 ))
	sleep 1
}
has() { grep -qx "$1" "$M" 2>/dev/null; }
# menu_has COLOUR: the open menu (MX MY MW MH) shows at least 50 pixels of that colour
menu_has() {
	screen /tmp/screen.png
	n=$(magick /tmp/screen.png -crop "${MW}x${MH}+${MX}+${MY}" +repage -fill black +opaque "$1" \
		-fill white -opaque "$1" -format '%[fx:int(mean*w*h)]' info: 2>/dev/null)
	[ "${n:-0}" -ge 50 ]
}
# click_in_menu COLOUR: clicks the middle of COLOUR inside the open menu
click_in_menu() {
	screen /tmp/screen.png
	box=$(magick /tmp/screen.png -crop "${MW}x${MH}+${MX}+${MY}" +repage -fill black +opaque "$1" \
		-fill white -opaque "$1" -trim -format '%w %h %X %Y' info: 2>/dev/null) || return 1
	set -- $box
	[ "${1:-0}" -ge 4 ] || return 1
	click_at $(( MX + ${3#+} + $1 / 2 )) $(( MY + ${4#+} + $2 / 2 ))
}
# box COLOUR [WxH+X+Y]: "w h x y" of the pixels of COLOUR on the screen, or in that region of
# it, in screen coordinates; fails when there are none
box() {
	screen /tmp/screen.png
	region=${2:-}
	set -- $(magick /tmp/screen.png ${region:+-crop "$region" +repage} -fill black +opaque "$1" \
		-fill white -opaque "$1" -trim -format '%w %h %X %Y' info: 2>/dev/null)
	[ "${1:-0}" -ge 2 ] && [ "${2:-0}" -ge 2 ] || return 1
	ox=0 oy=0
	[ -n "$region" ] && { r=${region#*+}; ox=${r%+*} oy=${r#*+}; }
	echo "$1 $2 $(( ${3#+} + ox )) $(( ${4#+} + oy ))"
}
# bar: the region of the screen with the tray (KDE's panel is at the bottom)
bar() { if [ "$host" = kde ]; then echo "${SW}x60+0+$(( SH - 60 ))"; else echo "${SW}x30+0+0"; fi; }
# stacked REGION [flipped]: the chart of case 4 is in the region: blue (the second series) sits on
# green (the first), over the same columns; blue is about twice as tall (30 70), or green is
# when flipped (70 30)
stacked() {
	g=$(box "$GREEN" "$1") || return 1
	b=$(box "$BLUE" "$1") || return 1
	flipped=${2:-}
	# shellcheck disable=SC2086
	set -- $g $b
	echo "  green ${1}x${2} at $3,$4; blue ${5}x${6} at $7,$8"
	if [ -n "$flipped" ]; then tall=$2 short=$6; else tall=$6 short=$2; fi
	[ $(( $8 + $6 )) -le $(( $4 + 2 )) ] && [ $(( $8 + $6 )) -ge $(( $4 - 2 )) ] \
		&& [ $(( tall * 10 )) -ge $(( short * 15 )) ] && [ $(( tall * 10 )) -le $(( short * 35 )) ] \
		&& [ "$7" -lt $(( $3 + $1 )) ] && [ "$3" -lt $(( $7 + $5 )) ]
}
# quarters: the picture of case 5 is in the tray with its quarters in place: red left of green
# and above blue, yellow right of blue and below green, each about the same size
quarters() {
	for c in "$RED" "$GREEN" "$BLUE" "$YELLOW"; do box "$c" >/dev/null || { echo "  no $c"; return 1; }; done
	# shellcheck disable=SC2046
	set -- $(box "$RED") $(box "$GREEN") $(box "$BLUE") $(box "$YELLOW")
	echo "  red ${1}x${2} at $3,$4; green ${5}x${6} at $7,$8; blue ${9}x${10} at ${11},${12}; yellow ${13}x${14} at ${15},${16}"
	near() { [ $(( $1 - $2 )) -le 2 ] && [ $(( $2 - $1 )) -le 2 ]; }
	[ "$3" -lt "$7" ] && near "$4" "$8" \
		&& [ "$4" -lt "${12}" ] && near "$3" "${11}" \
		&& [ "${15}" -gt "${11}" ] && near "${16}" "${12}" \
		&& [ "${16}" -gt "$8" ] && near "${15}" "$7" \
		&& near "$1" "${13}" && near "$2" "${14}" && [ "$1" -ge 4 ]
}
# wait_file PATH SECONDS: PATH exists within SECONDS
wait_file() { n=0; while [ $n -lt $(( $2 * 4 )) ]; do [ -e "$1" ] && return 0; sleep 0.25; n=$((n + 1)); done; return 1; }
# inst NAME: what a command sees in GST_INSTANCE (v2 sets none)
inst() { if [ -n "$V2" ]; then echo none; else echo "$1"; fi; }
# gst CONFIG LOG: starts gensystray in the background ($! is its pid)
gst() {
	if [ -n "$V2" ]; then
		(cd /v2/src && GENSYSTRAY_PATH=$1 exec ./gensystray) >"$2" 2>&1 &
	else
		"$BIN/gensystray" --config "$1" >"$2" 2>&1 &
	fi
}
alive() { kill -0 "$1" 2>/dev/null; }
dead_within() { n=0; while [ $n -lt $(( $2 * 4 )) ]; do alive "$1" || return 0; sleep 0.25; n=$((n + 1)); done; return 1; }
grows() { a=$(wc -l < "$1"); sleep 2.5; [ "$(wc -l < "$1")" -gt "$a" ]; }
stays() { a=$(wc -l < "$1"); sleep 2.5; [ "$(wc -l < "$1")" -eq "$a" ]; }

magick -size 64x64 "xc:$RED" /tmp/red.png
magick -size 64x64 "xc:$BLUE" /tmp/blue.png

say "starting $desk"
case $host in
i3)
	mkdir -p ~/.config/i3
	# tray_output names the output: Xvfb has no primary output, so i3bar's default shows no tray
	printf 'font pango:DejaVu Sans 10\nbar {\n  position top\n  tray_output screen\n}\n' > ~/.config/i3/config
	i3 >/tmp/desk.log 2>&1 &
	sleep 2
	;;
kde)
	export LIBGL_ALWAYS_SOFTWARE=1 QT_QPA_PLATFORM=xcb XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true XDG_SESSION_TYPE=x11
	plasmashell >/tmp/desk.log 2>&1 &
	n=0
	until xwininfo -root -tree | grep -q "\"plasmashell\".* ${SW}x60+0+$(( SH - 60 ))" || [ $n -ge 60 ]; do sleep 1; n=$((n + 1)); done
	sleep 5
	;;
sway)
	mkdir -p ~/.config/sway ~/.config/waybar
	printf 'output HEADLESS-1 resolution %sx%s\ndefault_border none\nbar {\n  swaybar_command waybar\n}\n' "$SW" "$SH" \
		> ~/.config/sway/config
	# waybar's tray is its own StatusNotifierWatcher and host
	echo '{ "position": "top", "height": 26, "modules-right": ["tray"], "tray": { "icon-size": 20, "spacing": 6 } }' \
		> ~/.config/waybar/config
	sway >/tmp/desk.log 2>&1 &
	n=0
	until ls /tmp/xdg/sway-ipc.*.sock >/dev/null 2>&1 || [ $n -ge 20 ]; do sleep 0.5; n=$((n + 1)); done
	WAYLAND_DISPLAY=$(ls /tmp/xdg | grep -m1 '^wayland-[0-9]*$') SWAYSOCK=$(ls /tmp/xdg/sway-ipc.*.sock | head -1)
	export WAYLAND_DISPLAY SWAYSOCK XDG_CURRENT_DESKTOP=sway
	# gensystray must see Wayland, not sway's Xwayland
	unset DISPLAY
	wayvnc 127.0.0.1 5900 >/tmp/vnc.log 2>&1 &
	sleep 3
	;;
esac
shot 0_desktop
if [ "$MODE" = showcase ]; then
	. /src/debug/rust/showcase.sh
	exit 0
fi

# --- case 1
say "case 1: one config, one icon"
cat > /tmp/single.cfg <<'EOF'
tray {
  tooltip = "single"
  icon = "/tmp/red.png"
  login_env = false
}
item "Mark one" { command = "echo single:${GST_INSTANCE:-none} >> /tmp/marker" }
item "Mark two" { command = "echo two >> /tmp/marker"  key = "t" }
EOF
# v2 has no `key`
[ -n "$V2" ] && sed -i 's/  key = "t"//' /tmp/single.cfg
gst /tmp/single.cfg /tmp/single.log
p1=$!
if [ "$desk" = kde ]; then
	# kded owns org.kde.StatusNotifierWatcher from the start but loads the watcher module only
	# when asked; until then a registration fails and gensystray retries. Load it now, as the
	# session does, so the retry path runs too.
	sleep 3
	dbus-send --session --print-reply --dest=org.kde.kded6 /kded org.kde.kded6.loadModule \
		string:statusnotifierwatcher >/dev/null
fi
check "1: the icon is in the tray" wait_color "$RED" 20
shot 1_icon
case $desk in
v2-i3) ;;
i3) check "1: auto chose XEmbed: the helper's icon window sits in i3bar" \
	sh -c "xwininfo -root -tree | grep -A3 '(\"bar-0\" \"i3bar\")' | grep -q '\"gensystray-xembed\"'" ;;
kde | sway) check "1: auto chose StatusNotifierItem: the tray's watcher lists gensystray's item" \
	sh -c "dbus-send --session --print-reply --dest=org.kde.StatusNotifierWatcher /StatusNotifierWatcher \
		org.freedesktop.DBus.Properties.Get string:org.kde.StatusNotifierWatcher \
		string:RegisteredStatusNotifierItems | grep -q 'StatusNotifierItem-$p1-'" ;;
esac
check "1: a click on the icon opens the menu (left; right in v2)" open_menu "$RED"
shot 1_menu
click_item 0 3
check "1: the entry ran its command (single:none)" has single:none
if [ -z "$V2" ]; then
	# a window that has the keyboard, as on a desktop in use: the open menu takes the keys from it
	: >/tmp/focus.keys
	python3 /src/debug/rust/focus_window.py /tmp/focus.keys 2>/dev/null &
	focus=$!
	sleep 2
	open_menu "$RED" && keys t
	sleep 1
	check "1: the key of an entry runs it while the menu is open (key = \"t\")" has two
	check "1: ... and the window that had the keyboard did not get it" test ! -s /tmp/focus.keys
	kill $focus 2>/dev/null
	wait $focus 2>/dev/null
	sleep 0.5
fi
open_menu "$RED" && click_item 2 3
check "1: Exit ends gensystray" dead_within $p1 10
check "1: Exit removes the icon" gone_color "$RED" 10
echo "log:"; sed 's/^/  /' /tmp/single.log

# --- case 3a
say "case 3a: one config, two instances"
cat > /tmp/multi.cfg <<'EOF'
instance "alpha" {
  tray {
    icon = "/tmp/red.png"
    tooltip = "alpha"
    login_env = false
  }
  item "Alpha mark" { command = "echo alpha:${GST_INSTANCE:-none} >> /tmp/marker" }
}
instance "beta" {
  tray {
    icon = "/tmp/blue.png"
    tooltip = "beta"
    login_env = false
  }
  item "Beta mark" { command = "echo beta:${GST_INSTANCE:-none} >> /tmp/marker" }
}
EOF
gst /tmp/multi.cfg /tmp/multi.log
p3=$!
check "3a: alpha's icon is in the tray" wait_color "$RED" 20
check "3a: beta's icon is in the tray" wait_color "$BLUE" 20
shot 3a_icons
check "3a: alpha's menu opens" open_menu "$RED"
shot 3a_menu_alpha
click_item 0 2
check "3a: alpha's entry ran in alpha (alpha:$(inst alpha))" has "alpha:$(inst alpha)"
check "3a: beta's menu opens" open_menu "$BLUE"
shot 3a_menu_beta
click_item 0 2
check "3a: beta's entry ran in beta (beta:$(inst beta))" has "beta:$(inst beta)"
open_menu "$RED" && click_item 1 2
check "3a: alpha's Exit removes alpha's icon" gone_color "$RED" 10
check "3a: beta's icon stays" find_color "$BLUE"
check "3a: gensystray still runs for beta" alive $p3
shot 3a_after_alpha_exit
open_menu "$BLUE" && click_item 1 2
check "3a: the last Exit ends gensystray" dead_within $p3 10
echo "log:"; sed 's/^/  /' /tmp/multi.log

# --- case 3b
say "case 3b: two configs, two processes"
for n in one two; do
	[ $n = one ] && icon=red sleep=811 || icon=blue sleep=822
	cat > /tmp/$n.cfg <<EOF
tray {
  icon = "/tmp/$icon.png"
  tooltip = "$n"
  login_env = false
}
item "$n mark" { command = "echo $n:\${GST_INSTANCE:-none} >> /tmp/marker" }
item "$n long" { command = "sleep $sleep" }
item "$n tick" {
  live {
    refresh = "1s"
    update_label = "echo t >> /tmp/$n-ticks; echo $n tick"
  }
}
EOF
done
gst /tmp/one.cfg /tmp/one.log
pa=$!
gst /tmp/two.cfg /tmp/two.log
pb=$!
check "3b: process one's icon is in the tray" wait_color "$RED" 20
check "3b: process two's icon is in the tray" wait_color "$BLUE" 20
shot 3b_icons
check "3b: one's menu opens" open_menu "$RED"
shot 3b_menu_one
click_item 0 4
check "3b: one's entry ran (one:none)" has one:none
check "3b: two's menu opens" open_menu "$BLUE"
shot 3b_menu_two
click_item 0 4
check "3b: two's entry ran (two:none)" has two:none
open_menu "$RED" && click_item 1 4
open_menu "$BLUE" && click_item 1 4
check "3b: one's long command runs" pgrep -f "^sleep 811|-c sleep 811"
check "3b: two's long command runs" pgrep -f "^sleep 822|-c sleep 822"
open_menu "$RED" && click_item 3 4
check "3b: one's Exit ends process one" dead_within $pa 10
check "3b: one's icon goes" gone_color "$RED" 10
check "3b: process two still runs" alive $pb
check "3b: two's icon stays" find_color "$BLUE"
check "3b: two's live command keeps running" grows /tmp/two-ticks
check "3b: one's live command stopped" stays /tmp/one-ticks
check "3b: two's long command still runs" pgrep -f "^sleep 822|-c sleep 822"
shot 3b_after_one_exit
check "3b: two's menu still opens" open_menu "$BLUE"
click_item 0 4
check "3b: two's entry still runs" test "$(grep -cx two:none "$M")" -eq 2
open_menu "$BLUE" && click_item 3 4
check "3b: two's Exit ends process two" dead_within $pb 10
echo "logs:"; sed 's/^/  one: /' /tmp/one.log; sed 's/^/  two: /' /tmp/two.log

# --- case 4
if [ -z "$V2" ]; then
	say "case 4: a chart as the tray icon, fed by a stream"
	cat > /tmp/chart.cfg <<'CFG'
tray { login_env = false }
item "Load" {
  command = ["touch", "/tmp/chart-clicked"]
  live {
    stream = "while :; do if [ -e /tmp/flip ]; then echo 70 30; else echo 30 70; fi; sleep 0.2; done"
    chart { min = 0  max = 100  points = 10  style = "stacked_area"  color = ["#00ff00", "#0000ff"] }
  }
}
CFG
	rm -f /tmp/flip
	gst /tmp/chart.cfg /tmp/chart.log
	pc=$!
	check "4: the chart is in the tray" wait_color "$GREEN" 20
	# ten samples fill it
	sleep 3
	shot 4_chart
	check "4: the tray chart stacks blue (70) on green (30)" stacked "$(bar)"
	check "4: the chart's menu opens" open_menu "$GREEN"
	shot 4_chart_menu
	# the stream's numbers change while the menu is open: the charts follow, without a reopen
	touch /tmp/flip
	sleep 3
	shot 4_chart_flipped
	check "4: the tray chart follows: green (70) under blue (30) now" stacked "$(bar)" flipped
	# gensystray's own GTK menu draws the chart under the label: the XEmbed helper's menu on i3,
	# the popup on KDE and waybar
	check "4: the menu shows the chart (green inside the menu)" menu_has "$GREEN"
	check "4: the open menu's chart follows too: green (70) under blue (30)" \
		stacked "${MW}x${MH}+${MX}+${MY}" flipped
	rm -f /tmp/chart-clicked
	check "4: a click on the chart runs the item" click_in_menu "$GREEN"
	check "4: ... its command ran" wait_file /tmp/chart-clicked 5
	open_menu "$GREEN"
	# the last entry is Exit; the chart row above it is taller than the others
	click_last
	check "4: Exit ends gensystray and its stream" dead_within $pc 10
	check "4: the stream's loop is gone" sh -c '! pgrep -f "echo 30 7[0]; fi"'
	echo "log:"; sed 's/^/  /' /tmp/chart.log
fi

# --- case 5
say "case 5: a picture as the icon"
magick -size 32x32 "xc:$RED" "xc:$GREEN" +append \( -size 32x32 "xc:$BLUE" "xc:$YELLOW" +append \) -append /tmp/quarters.png
cat > /tmp/picture.cfg <<'CFG'
tray { icon = "/tmp/quarters.png"  login_env = false }
item "Nothing" { command = "true" }
CFG
gst /tmp/picture.cfg /tmp/picture.log
pp=$!
check "5: the picture is in the tray" wait_color "$YELLOW" 20
shot 5_picture
check "5: its four quarters are in their places" quarters
open_menu "$RED" && click_item 1 2
check "5: Exit ends gensystray" dead_within $pp 10

# --- case 6
if [ "$host" != i3 ]; then
	say "case 6: popup = false keeps the desktop's menu"
	cat > /tmp/nopopup.cfg <<'CFG'
tray { icon = "/tmp/red.png"  popup = false  login_env = false }
item "Desktop mark" { command = "echo desktop >> /tmp/marker" }
CFG
	gst /tmp/nopopup.cfg /tmp/nopopup.log
	pn=$!
	check "6: the icon is in the tray" wait_color "$RED" 20
	check "6: no popup helper runs" sh -c '! pgrep -f "gensystray-xembed --popup$"'
	check "6: a click opens the desktop's menu" open_menu "$RED"
	shot 6_desktop_menu
	click_item 0 2
	check "6: its entry ran" has desktop
	open_menu "$RED" && click_item 1 2
	check "6: Exit ends gensystray" dead_within $pn 10
fi

say "marker file"; sed 's/^/  /' "$M"
[ $failed -eq 0 ] && echo "ALL PASSED ($desk)" || echo "SOME CHECKS FAILED ($desk)"
exit $failed
