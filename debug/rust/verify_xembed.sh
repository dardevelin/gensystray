#!/bin/bash
# Inside the container: XEmbed smoke test on Xvfb with stalonetray as the tray host.
set -euo pipefail
HELPER=/target/release/gensystray-xembed
DEMO=/target/release/examples/linux_tray_demo
step() { echo; echo "--- $*"; }

# background jobs started here must not outlive the script: they would hold a caller's pipe open
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
Xvfb :99 -screen 0 640x200x24 -nolisten tcp >/dev/null 2>&1 &
export DISPLAY=:99
sleep 1
stalonetray --geometry 4x1+0+0 --icon-size 24 --kludges force_icons_size --log-level err >/dev/null 2>&1 &
sleep 1
magick -size 64x64 xc:none -fill red -draw 'circle 32,32 32,4' /tmp/red.png

# click the first docked icon: centre of stalonetray's first slot
tray_click() {
    local win; win=$(xdotool search --class stalonetray | head -1)
    eval "$(xdotool getwindowgeometry --shell "$win")"
    xdotool mousemove $((X + 12)) $((Y + 12)) click "$1"
}

step "helper without a display"
DISPLAY= $HELPER < /dev/null || echo "exit=$?"

step "helper alone, fed a proto snapshot"
mkfifo /tmp/in
$HELPER < /tmp/in > /tmp/helper.out &
HPID=$!
exec 3>/tmp/in
printf '%s\n' "title Demo" "tooltip hello" "bar 42%" "icon file /tmp/red.png" "label Header" \
    "item 1 0 First action" "item 1 1 Second" "sep" "sub More" "item 1 2 Nested" "end" "commit" >&3
sleep 2
echo "window tree (stalonetray and its embedded child):"
xwininfo -root -tree | grep -iE 'stalonetray|gensystray' | sed 's/^ */  /'
step "right click -> menu, Down Return -> first sensitive item"
tray_click 3; sleep 0.7
xwininfo -root -tree | grep -iE 'gensystray-xembed' | grep -v ' 1x1' | sed 's/^ */  menu? /' | head -3
import -window root /out/xembed_menu.png
xdotool key Down Return; sleep 0.5
echo "helper stdout: $(cat /tmp/helper.out)"
grep -q '^activate 1 0$' /tmp/helper.out || { echo "FAIL: no activate"; exit 1; }
grep -q '^opened$' /tmp/helper.out || { echo "FAIL: the helper did not report opened"; exit 1; }

step "live label update while the menu is open (same structure -> in place)"
tray_click 1; sleep 0.5
printf '%s\n' "title Demo" "icon file /tmp/red.png" "label Header" \
    "item 2 0 First action (updated)" "item 2 1 Second" "sep" "sub More" "item 2 2 Nested" "end" "commit" >&3
sleep 0.5
import -window root /out/xembed_menu_updated.png
xdotool key Down Return; sleep 0.5
echo "helper stdout: $(tr '\n' ' ' < /tmp/helper.out)"
grep -q '^activate 2 0$' /tmp/helper.out || { echo "FAIL: in-place update did not switch generation"; exit 1; }
step "RSS of the helper (GTK3, idle)"
grep -E 'VmRSS|Threads' /proc/$HPID/status
step "stdin closed -> helper exits"
exec 3>&-
sleep 0.5
if kill -0 $HPID 2>/dev/null; then echo "FAIL: helper still running"; exit 1; else wait $HPID; echo "helper exited with $?"; fi
import -window root /out/xembed_after_exit.png

step "full chain: XembedTray in the demo -> helper -> click -> MenuActivated"
DEMO_ICON=/tmp/red.png $DEMO xembed $HELPER > /tmp/demo.log 2>&1 &
DPID=$!
sleep 2
import -window root /out/xembed_docked.png
tray_click 1; sleep 0.7
xdotool key Down Return; sleep 0.5
cat /tmp/demo.log
grep -q '^click 0 1 0$' /tmp/demo.log || { echo "FAIL: click did not reach the core channel"; exit 1; }
grep -q 'MenuOpened' /tmp/demo.log || { echo "FAIL: opened did not reach the core channel"; exit 1; }

step "helper killed -> supervisor restarts it with the last snapshot"
OLD=$(pgrep -P $DPID | head -1)
kill -9 "$OLD"; sleep 2
NEW=$(pgrep -P $DPID | head -1 || true)
echo "old helper pid=$OLD new helper pid=${NEW:-none}"
cat /tmp/demo.log | grep -i restart || true
tray_click 1; sleep 0.7
xdotool key Down Down Return; sleep 0.5
grep '^click' /tmp/demo.log

step "RSS: demo (daemon side of XEmbed) and helper"
grep -E 'VmRSS|Threads' /proc/$DPID/status | sed 's/^/demo   /'
grep -E 'VmRSS|Threads' /proc/$NEW/status | sed 's/^/helper /'
kill $DPID; sleep 0.7
echo "helpers left after demo exit: $(pgrep -fc "^[^ ]*gensystray-xembed" || true)"
