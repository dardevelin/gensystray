# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
#
# The chart demos on a real tray host, for screenshots: sourced by desktop_test.sh in showcase
# mode (`desktop.sh showcase`), after its helpers. Each demo runs alone: its icon is where the
# bar changed after it started; a click opens its menu, which is shot, shot again later (the
# charts update while it is open), and closed by a click on the desktop. The numbers come from
# random walks (walk.sh), so the charts move as they would with real data.
#
# Screenshots go to /out/showcase/<desktop>_<demo>_{bar,menu,later}.png, with the regions of the
# icon and the menu in <desktop>_<demo>.txt. Nothing here is a check: see the test cases.

SHOW=/out/showcase
mkdir -p "$SHOW"
# Plasma's StatusNotifierWatcher is a kded module that loads when asked (see case 1)
[ "$host" = kde ] && dbus-send --session --print-reply --dest=org.kde.kded6 /kded org.kde.kded6.loadModule \
	string:statusnotifierwatcher >/dev/null
# `points` is small in these demos, so that each chart is full by the time it is shot

# walk.sh SERIES PERIOD [SUFFIX] [PREFIX]: random walks between 2 and 98, one line every PERIOD
# seconds, such as "line: 37 50 12" or "41%"
cat > /tmp/walk.sh <<'EOF'
#!/bin/sh
seed=$(od -An -N4 -tu4 /dev/urandom)
exec awk -v n="${1:-1}" -v p="${2:-0.3}" -v suf="${3:-}" -v pre="${4:-}" -v seed="$seed" 'BEGIN {
	srand(seed)
	for (i = 1; i <= n; i++) v[i] = 20 + rand() * 60
	while (1) {
		line = pre
		for (i = 1; i <= n; i++) {
			v[i] += (rand() - 0.5) * 16
			if (v[i] < 2) v[i] = 2
			if (v[i] > 98) v[i] = 98
			line = line sprintf("%s%d%s", (i > 1 || pre != "") ? " " : "", v[i], suf)
		}
		print line
		fflush()
		system("sleep " p)
	}
}'
EOF
chmod +x /tmp/walk.sh

# the files of the file demos: one written as it goes, one that does not change
: > /tmp/temps.log
/tmp/walk.sh 1 0.4 °C >> /tmp/temps.log &
printf '%s\n' "8412 steps" "10230 steps" "6120 steps" "12004 steps" "9870 steps" "4310 steps" "11560 steps" \
	"7700 steps" "13210 steps" "9050 steps" "5600 steps" "10900 steps" "12480 steps" "8820 steps" > /tmp/steps.txt
: > /tmp/load.log
/tmp/walk.sh 3 0.5 >> /tmp/load.log &

mk() { printf 'tray { login_env = false }\n%s\n' "$2" > "/tmp/show_$1.cfg"; }
mk cpu 'item "CPU" {
  command = ["touch", "/tmp/clicked"]
  live {
    stream = "/tmp/walk.sh 1 0.3 %"
    chart { style = "area"  min = 0  max = 100  points = 25  label = "above"  y_label = "%"  x_label = "time" }
  }
}'
mk temps 'item "Temperature" {
  live {
    data_file = "/tmp/temps.log"
    chart { style = "line"  points = 60  label = "below"  y_label = "°C"  x_label = "readings" }
  }
}'
mk load 'item "Load" {
  command = ["touch", "/tmp/clicked"]
  live {
    data_file = "/tmp/load.log"
    chart { style = "line"  points = 90  y_label = "load" }
  }
}'
mk steps 'item "Steps" {
  command = ["touch", "/tmp/clicked"]
  live {
    data_file = "/tmp/steps.txt"
    chart { style = "bars"  points = 14  min = 0  x_label = "days"  color = ["#30d158"] }
  }
}'
mk net 'item "Network" {
  live {
    stream = "/tmp/walk.sh 2 0.3"
    chart { style = "mirror"  points = 25  label = "below"  y_label = "up / down" }
  }
}'
mk system 'item "System" {
  live {
    stream = "/tmp/walk.sh 3 0.5 % \"cpu mem disk\""
    chart { style = "ring"  label = "below" }
  }
}'
mk heat 'item "Cores" {
  live {
    stream = "/tmp/walk.sh 4 0.3"
    chart { style = "heatmap"  min = 0  max = 100  points = 25  label = "above" }
  }
}'
# the 13 styles, in two menus; the first chart of each is the tray icon
styles() {
	first=1
	for s in "$@"; do
		tray=false; [ $first = 1 ] && tray=true; first=0
		printf 'item "%s" {\n  live {\n    stream = "/tmp/walk.sh 3 0.4 \\"\\" %s:"\n' "$s" "$s"
		printf '    chart { style = "%s"  points = 20  label = "above"  in_tray = %s  axes = false }\n  }\n}\n' "$s" "$tray"
	done
}
mk styles1 "$(styles line step area stacked_area bars stacked_bars mirror)"
mk styles2 "$(styles dots heatmap meter ring pie donut)"

# bar_region: where the tray icons are, as WxH+X+Y
bar_region() {
	case $host in
	kde) echo "${SW}x60+0+$(( SH - 60 ))" ;;
	*) echo "${SW}x30+0+0" ;;
	esac
}
# changed BEFORE AFTER [REGION]: "w h x y" of what changed between two screenshots (in a region)
changed() {
	region=${3:-}
	set -- $(magick "$1" "$2" -compose difference -composite ${region:+-crop "$region" +repage} \
		-threshold 3% -trim -format '%w %h %X %Y' info: 2>/dev/null)
	[ "${1:-0}" -ge 4 ] || return 1
	ox=0 oy=0
	[ -n "$region" ] && { r=${region#*+}; ox=${r%+*} oy=${r#*+}; }
	echo "$1 $2 $(( ${3#+} + ox )) $(( ${4#+} + oy ))"
}

# demo NAME: runs /tmp/show_NAME.cfg alone, shoots its bar and its open menu twice
demo() {
	say "showcase: $1"
	screen /tmp/b.png
	gst "/tmp/show_$1.cfg" "/tmp/show_$1.log"
	pid=$!
	# the charts fill from the right; give them time
	sleep 10
	screen /tmp/a.png
	cp /tmp/a.png "$SHOW/${desk}_$1_bar.png"
	icon=$(changed /tmp/b.png /tmp/a.png "$(bar_region)") || { echo "  no icon"; kill $pid; return; }
	# shellcheck disable=SC2086
	set -- "$1" $icon
	# the icon is at the left of what changed: on KDE the tray's arrow moves over for it
	iw=$(( $2 < 24 ? $2 : 24 ))
	cx=$(( $4 + iw / 2 )) cy=$(( $5 + $3 / 2 ))
	screen /tmp/b.png
	click_at $cx $cy $BTN
	sleep 2
	screen "$SHOW/${desk}_$1_menu.png"
	menu=$(changed /tmp/b.png "$SHOW/${desk}_$1_menu.png") || menu="0 0 0 0"
	sleep 3
	screen "$SHOW/${desk}_$1_later.png"
	echo "icon $icon" > "$SHOW/${desk}_$1.txt"
	echo "menu $menu" >> "$SHOW/${desk}_$1.txt"
	echo "  icon $icon; menu $menu"
	# a click on the desktop closes the menu
	click_at $(( SW / 3 )) $(( SH / 2 ))
	sleep 1
	kill $pid
	dead_within $pid 10 || kill -9 $pid
	sleep 2
}

for d in cpu temps load steps net system heat styles1 styles2; do demo "$d"; done

# all of them at once: the bar full of charts
say "showcase: all"
pids=
for d in cpu temps load steps net system heat styles1 styles2; do
	gst "/tmp/show_$d.cfg" "/tmp/show_all_$d.log"
	pids="$pids $!"
done
sleep 10
screen "$SHOW/${desk}_all_bar.png"
# shellcheck disable=SC2086
kill $pids
sleep 2
