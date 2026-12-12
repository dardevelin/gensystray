#!/usr/bin/env python3
"""compose assets/v3/preview.png with ImageMagick (usage: preview_v3.py V3DIR WORKDIR)"""
import os, subprocess, sys

D, W = sys.argv[1], sys.argv[2]
FONT = "/System/Library/Fonts/Supplemental/Arial.ttf"
BG = "#F2F2F5"
MAC_L, MAC_D = "#E6E6E9", "#1F1F22"      # macOS menu bar, light / dark
LIN_L, LIN_D = "#F6F5F4", "#242424"      # GNOME / KDE panel, light / dark
MAC_INK_L = "#262626"                    # macOS draws templates at about 85 % black on light


def run(*a):
    subprocess.run(["magick", *a], check=True)


def zoom(src, k, dst):
    run(src, "-filter", "point", "-resize", f"{k * 100}%", dst)
    return dst


def tint(src, colour, dst):
    """recolour an alpha-only image (what macOS / GTK do with template / symbolic icons)"""
    run(src, "-alpha", "extract", "(", "+clone", "-fill", colour, "-colorize", "100", ")",
        "+swap", "-alpha", "off", "-compose", "copy-opacity", "-composite", dst)
    return dst


def tint_sym(svg_path, colour, err_colour, n, dst):
    with open(svg_path) as fh:
        s = fh.read()
    s = s.replace("#bebebe", colour).replace("#cc0000", err_colour)
    tmp = dst + ".svg"
    with open(tmp, "w") as fh:
        fh.write(s)
    subprocess.run(["rsvg-convert", "-w", str(n), "-h", str(n), tmp, "-o", dst], check=True)
    return dst


place = []   # (image, x, y)
text = []    # (x, y, size, colour, string)
rects = []   # (x, y, w, h, colour)
WIDTH = 1500

# ---------------------------------------------------------------- app icon
y = 30
text.append((30, y + 16, 20, "#333338", "App icon (app/gensystray-*.png, gensystray.icns)"))
y += 34
x = 30
for s in (256, 128, 64, 32, 16):
    place.append((f"{D}/app/gensystray-{s}.png", x, y + 256 - s))
    text.append((x, y + 278, 13, "#77777C", str(s)))
    x += s + 28
place.append((zoom(f"{D}/app/gensystray-32.png", 4, f"{W}/z-app32.png"), x + 20, y + 128))
text.append((x + 20, y + 278, 13, "#77777C", "32 x4 (hinted)"))
place.append((zoom(f"{D}/app/gensystray-16.png", 4, f"{W}/z-app16.png"), x + 168, y + 192))
text.append((x + 168, y + 278, 13, "#77777C", "16 x4 (hinted)"))
y += 310

# ---------------------------------------------------------------- macOS menu bar
text.append((30, y + 16, 20, "#333338", "macOS menu bar (tray/macos/*Template*.png, recoloured by the system)"))
y += 34
mac = f"{D}/tray/macos"
for bar, ink, name in ((MAC_L, MAC_INK_L, "light"), (MAC_D, "#FFFFFF", "dark")):
    rects.append((30, y, WIDTH - 60, 110, bar))
    x = 50
    for kind in ("trayTemplate", "trayErrorTemplate"):
        g1 = tint(f"{mac}/{kind}.png", ink, f"{W}/{kind}-{name}.png")
        g2 = tint(f"{mac}/{kind}@2x.png", ink, f"{W}/{kind}2-{name}.png")
        place.append((g1, x, y + 44))
        place.append((g2, x + 40, y + 33))
        place.append((zoom(g1, 4, f"{W}/z-{kind}-{name}.png"), x + 110, y + 11))
        place.append((zoom(g2, 2, f"{W}/z2-{kind}-{name}.png"), x + 220, y + 11))
        x += 360
    lab = "#77777C" if "light" == name else "#9A9AA0"
    text.append((x + 20, y + 50, 14, lab, f"{name}: 22 px, 44 px (@2x), 22 x4, 44 x2"))
    text.append((x + 20, y + 72, 14, lab, "left pair normal, right pair error"))
    y += 120
y += 20

# ---------------------------------------------------------------- Linux panel
text.append((30, y + 16, 20, "#333338", "Linux panel: colour tray (tray/linux/gensystray-tray*.png) and symbolic"))
y += 34
lin = f"{D}/tray/linux"
for bar, sym_ink, name in ((LIN_L, "#2E3436", "light"), (LIN_D, "#FFFFFF", "dark")):
    rects.append((30, y, WIDTH - 60, 130, bar))
    x = 50
    for kind in ("gensystray-tray", "gensystray-tray-error"):
        xx = x
        for s in (16, 22, 24, 32, 48):
            place.append((f"{lin}/{kind}-{s}.png", xx, y + 65 - s // 2))
            xx += s + 12
        place.append((zoom(f"{lin}/{kind}-16.png", 4, f"{W}/z-{kind}-16.png"), xx + 6, y + 33))
        place.append((zoom(f"{lin}/{kind}-22.png", 4, f"{W}/z-{kind}-22.png"), xx + 84, y + 21))
        x = xx + 200
    # symbolic, recoloured the way GTK does (foreground colour, error class in red)
    for kind, err in (("gensystray-symbolic", False), ("gensystray-error-symbolic", True)):
        g = tint_sym(f"{lin}/{kind}.svg", sym_ink, "#E01B24", 16, f"{W}/{kind}-{name}.png")
        place.append((g, x, y + 57))
        place.append((zoom(g, 4, f"{W}/z-{kind}-{name}.png"), x + 28, y + 33))
        x += 110
    y += 140
lab = "#77777C"
text.append((50, y + 6, 14, lab, "colour: normal 16 22 24 32 48, 16 x4, 22 x4   |   error, same order   |"
             "   symbolic 16 + x4 (normal, error)"))
y += 30

H = y + 10
args = ["-size", f"{WIDTH}x{H}", f"xc:{BG}"]
for x, yy, w, h, c in rects:
    args += ["-fill", c, "-draw", f"rectangle {x},{yy} {x + w - 1},{yy + h - 1}"]
for img, x, yy in place:
    args += [img, "-geometry", f"+{x}+{yy}", "-composite"]
args += ["-font", FONT]
for x, yy, sz, c, s in text:
    args += ["-pointsize", str(sz), "-fill", c, "-annotate", f"+{x}+{yy}", s]
args.append(os.path.join(D, "preview.png"))
run(*args)
