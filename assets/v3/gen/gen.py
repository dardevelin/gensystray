#!/usr/bin/env python3
"""gensystray alternative icon directions E-I: matte, light, no prompt (stdlib only).

usage: gen.py OUTDIR
writes alt-<x>.svg (1024 app icon), alt-<x>-tray-22.svg, alt-<x>-tray-16.svg
"""
import math, os, sys


# greens sampled from the shipped icon (assets/icons/gensystray.svg / icon_256.png)
GREEN = "#1D9E75"     # highlighted row
GREEN_L = "#5DCAA5"   # signal arcs / rows
GREEN_P = "#E1F5EE"   # prompt text on the green row
GREEN_INK = "#136B50" # darker step of GREEN, line-art ink
GRAPHITE = "#2F3A3C"
LINE = "#BCC4C1"      # plain menu rows


def f(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def squircle(x, y, w, h, n=5.0, steps=240):
    """superellipse plate, close to the macOS continuous-corner tile"""
    cx, cy, a, b = x + w / 2, y + h / 2, w / 2, h / 2
    p = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        c, s = math.cos(t), math.sin(t)
        px = cx + a * math.copysign(abs(c) ** (2 / n), c)
        py = cy + b * math.copysign(abs(s) ** (2 / n), s)
        p.append(f"{f(px)} {f(py)}")
    return "M" + " L".join(p) + "Z"


PLATE_D = squircle(100, 100, 824, 824)


def svg(w, body, defs=""):
    d = f"<defs>{defs}</defs>\n" if defs else ""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {w}" width="{w}" height="{w}">\n'
            f"{d}{body}</svg>\n")


def plate(fill, edge="#000000", edge_op=".07"):
    return (f'<path d="{PLATE_D}" fill="{fill}"/>\n'
            f'<path d="{PLATE_D}" fill="none" stroke="{edge}" stroke-opacity="{edge_op}" stroke-width="2"/>\n')


def shadow(fid, dy, blur, op, color="#1A2A26"):
    return (f'<filter id="{fid}" x="-30%" y="-30%" width="160%" height="170%" color-interpolation-filters="sRGB">'
            f'<feGaussianBlur in="SourceAlpha" stdDeviation="{blur}"/>'
            f'<feOffset dy="{dy}" result="b"/>'
            f'<feFlood flood-color="{color}" flood-opacity="{op}"/>'
            f'<feComposite in2="b" operator="in"/>'
            f'<feMerge><feMergeNode/><feMergeNode in="SourceGraphic"/></feMerge></filter>')


def rr(x, y, w, h, r, fill, extra=""):
    return f'<rect x="{f(x)}" y="{f(y)}" width="{f(w)}" height="{f(h)}" rx="{f(r)}" fill="{fill}"{extra}/>\n'


def bar(x0, x1, y, h, fill, extra=""):
    """horizontal pill with round ends, y is the centre line"""
    return rr(x0, y - h / 2, x1 - x0, h, h / 2, fill, extra)


# ---------------------------------------------------------------- E dropdown sheet
def alt_e():
    body = plate("#F4F3EF")
    # menu bar across the top of the tile
    body += bar(196, 828, 250, 28, GRAPHITE)
    # the card hangs from one point under the bar (a tray icon position, right of centre)
    hx = 660
    cx0, cx1, cy0, cy1, cr = 284, 768, 330, 790, 60
    card = (f'<g filter="url(#sh)">'
            f'<path d="M{hx - 36} {cy0 + 2} L{hx} 288 L{hx + 36} {cy0 + 2} Z" fill="#FFFFFF" stroke="#FFFFFF" '
            f'stroke-width="12" stroke-linejoin="round"/>'
            f'{rr(cx0, cy0, cx1 - cx0, cy1 - cy0, cr, "#FFFFFF").strip()}</g>\n')
    body += card
    pad = 34
    hy0, hy1 = 500, 620
    body += bar(cx0 + 78, 610, 420, 44, LINE)
    # highlighted row: concentric radius = card radius - padding (60 - 34 = 26), floored at r/2 = 30
    body += rr(cx0 + pad, hy0, cx1 - cx0 - 2 * pad, hy1 - hy0, 30, GREEN)
    body += bar(cx0 + 78, 640, (hy0 + hy1) / 2, 44, "#FFFFFF")
    body += bar(cx0 + 78, 560, 700, 44, LINE)
    return svg(1024, body, shadow("sh", 18, 22, ".16"))


def tray_e(n):
    if 22 == n:
        d = ("M1 2h20v2H1z"                        # menu bar
             "M15 4h2v2h-2z"                       # the point the card hangs from
             "M8 6h12v12a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1z")   # card, right of centre
        k = "M10 8h6v2h-6z M9 11h10v3H9z M10 15h4v2h-4z"   # rows, middle = highlight band
    else:
        d = "M1 1h14v2H1z M11 3h2v1h-2z M5 4h10v9a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1z"
        k = "M7 6h5v1H7z M6 8h8v2H6z M7 11h3v1H7z"
    return svg(n, f'<path d="{d} {k}" fill="#000" fill-rule="evenodd"/>\n')


# ---------------------------------------------------------------- F live dot
def alt_f():
    body = plate(GREEN, "#000000", ".10")
    x0, x1, y0, y1, r = 252, 772, 262, 762, 84
    body += rr(x0, y0, x1 - x0, y1 - y0, r, "#FFFFFF")
    rows = (376, 512, 648)
    dx = x0 + 104
    # plain row
    body += f'<circle cx="{dx}" cy="{rows[0]}" r="26" fill="{LINE}"/>\n'
    body += bar(dx + 70, 640, rows[0], 40, LINE)
    # live row: green status dot with a pale halo
    body += f'<circle cx="{dx}" cy="{rows[1]}" r="60" fill="{GREEN_P}"/>\n'
    body += f'<circle cx="{dx}" cy="{rows[1]}" r="34" fill="{GREEN}"/>\n'
    body += bar(dx + 70, 680, rows[1], 44, GRAPHITE)
    # plain row
    body += f'<circle cx="{dx}" cy="{rows[2]}" r="26" fill="{LINE}"/>\n'
    body += bar(dx + 70, 590, rows[2], 40, LINE)
    return svg(1024, body)


def tray_f(n):
    if 22 == n:
        card = "M2 7a3 3 0 0 1 3-3h7v2H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-5h2v5a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3z"
        rows = "M7 9h6v2H7z M7 13h8v2H7z"
        dot = '<circle cx="17.5" cy="5.5" r="3.5" fill="#000"/>'
    else:
        card = "M8 3H3A2 2 0 0 0 1 5V13A2 2 0 0 0 3 15H12A2 2 0 0 0 14 13V8H12V13H3V5H8Z"
        rows = "M5 7h4v1H5z M5 10h6v1H5z"
        dot = '<circle cx="12.5" cy="3.5" r="2.5" fill="#000"/>'
    return svg(n, f'<path d="{card} {rows}" fill="#000"/>\n{dot}\n')


# ---------------------------------------------------------------- G line art
def alt_g():
    body = plate("#F6F6F3")
    sw = 34
    st = f'fill="none" stroke="{GREEN_INK}" stroke-width="{sw}" stroke-linecap="round" stroke-linejoin="round"'
    x0, x1, y0, y1, r = 262, 762, 252, 772, 84
    body += f'<rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" rx="{r}" {st}/>\n'
    # rows: line, hovered row as an outlined pill, line
    body += f'<path d="M{x0 + 96} 380 H{x1 - 170}" {st}/>\n'
    hy0, hy1, hp = 456, 568, 52
    body += (f'<rect x="{x0 + hp}" y="{hy0}" width="{x1 - x0 - 2 * hp}" height="{hy1 - hy0}" '
             f'rx="{r - hp}" {st}/>\n')
    body += f'<path d="M{x0 + 112} {(hy0 + hy1) / 2} H{x1 - 140}" {st}/>\n'
    body += f'<path d="M{x0 + 96} 644 H{x1 - 230}" {st}/>\n'
    return svg(1024, body)


def tray_g(n):
    # even weight: frame and rows share one stroke width (2 px at 22, 1 px at 16)
    if 22 == n:
        frame = '<rect x="3" y="3" width="16" height="16" rx="3.5" fill="none" stroke="#000" stroke-width="2"/>'
        rows = "M6 6h7v2H6z M6 10h2v2H6z M10 10h6v2h-6z M6 14h5v2H6z"
    else:
        frame = '<rect x="1.5" y="1.5" width="12" height="12" rx="2.5" fill="none" stroke="#000" stroke-width="1"/>'
        rows = "M4 4h6v1H4z M4 7h1v1H4z M6 7h5v1H6z M4 10h4v1H4z"
    return svg(n, f'{frame}\n<path d="{rows}" fill="#000"/>\n')


# ---------------------------------------------------------------- H monogram
def alt_h():
    body = plate("#F3EDDF")
    sw = 84
    st = (f'fill="none" stroke="{GREEN}" stroke-width="{sw}" stroke-linecap="round" '
          f'stroke-linejoin="round"')
    # three menu rows are the horizontals of a geometric single-storey g
    xl, xr = 336, 652          # bowl left edge (centre line) / stem
    y1, y2, y3 = 296, 520, 744 # top row, middle row (hovered), descender row
    r = (y2 - y1) / 2          # round left side of the bowl
    body += (f'<path d="M{xr} {y1} H{xl + r} A{r} {r} 0 0 0 {xl + r} {y2} H{xr + 52}" {st}/>\n')
    # stem with a flat top (Futura-like), down into the descender row
    rd = 110
    body += f'<path d="M{xr} {y1} V{y3 - rd} A{rd} {rd} 0 0 1 {xr - rd} {y3} H{xl + 30}" {st}/>\n'
    body += rr(xr - sw / 2, y1 - sw / 2, sw, sw / 2 + 1, 0, GREEN)
    body += rr(xr - sw / 2, y1 - sw / 2, sw / 2, sw, 0, GREEN)
    return svg(1024, body)


def tray_h(n):
    st = 'fill="none" stroke="#000" stroke-width="2" stroke-linecap="square" stroke-linejoin="miter"'
    if 22 == n:
        d1 = "M15 5H9.5A3.5 3.5 0 0 0 9.5 12H16"
        d2 = "M15 5V16A3 3 0 0 1 12 19H7"
    else:
        d1 = "M11 3H6.5A2.5 2.5 0 0 0 6.5 8H12"
        d2 = "M11 3V11A2 2 0 0 1 9 13H5"
    return svg(n, f'<path d="{d1}" {st}/>\n<path d="{d2}" {st}/>\n')


# ---------------------------------------------------------------- I toggle panel
def alt_i():
    body = plate("#ECEBE6")
    defs = (shadow("kn", 6, 9, ".22") +
            # inner shade for recessed tracks: soft dark band along the top edge
            '<filter id="in" x="-10%" y="-20%" width="120%" height="140%" color-interpolation-filters="sRGB">'
            '<feGaussianBlur in="SourceAlpha" stdDeviation="8"/><feOffset dy="8"/>'
            '<feComposite in2="SourceAlpha" operator="arithmetic" k2="-1" k3="1" result="i"/>'
            '<feFlood flood-color="#000" flood-opacity=".14"/><feComposite in2="i" operator="in"/>'
            '<feComposite in2="SourceGraphic" operator="over"/></filter>')
    tw, th = 300, 152
    tx = 724 - tw
    rows = (330, 524, 718)
    for i, cy in enumerate(rows):
        on = i != 1
        body += bar(300, 300 + (150 if i != 2 else 90), cy, 40, "#B9BEBB")
        if 0 == i:
            pass
        track = GREEN if on else "#D3D6D2"
        body += rr(tx, cy - th / 2, tw, th, th / 2, track, ' filter="url(#in)"')
        kx = tx + tw - th / 2 if on else tx + th / 2
        body += f'<circle cx="{kx}" cy="{cy}" r="{th / 2 - 14}" fill="#FFFFFF" filter="url(#kn)"/>\n'
    return svg(1024, body, defs)


def alt_i2():
    """two switches and a status dot"""
    body = plate("#ECEBE6")
    defs = (shadow("kn", 6, 9, ".22") +
            '<filter id="in" x="-10%" y="-20%" width="120%" height="140%" color-interpolation-filters="sRGB">'
            '<feGaussianBlur in="SourceAlpha" stdDeviation="8"/><feOffset dy="8"/>'
            '<feComposite in2="SourceAlpha" operator="arithmetic" k2="-1" k3="1" result="i"/>'
            '<feFlood flood-color="#000" flood-opacity=".14"/><feComposite in2="i" operator="in"/>'
            '<feComposite in2="SourceGraphic" operator="over"/></filter>')
    tw, th = 440, 200
    tx = 512 - tw / 2
    for cy, on in ((430, True), (680, False)):
        track = GREEN if on else "#D2D5D1"
        body += rr(tx, cy - th / 2, tw, th, th / 2, track, ' filter="url(#in)"')
        kx = tx + tw - th / 2 if on else tx + th / 2
        body += f'<circle cx="{kx}" cy="{cy}" r="{th / 2 - 18}" fill="#FFFFFF" filter="url(#kn)"/>\n'
    # status dot, top left, with a pale ring
    body += f'<circle cx="{tx + 44}" cy="240" r="52" fill="{GREEN_P}"/>\n'
    body += f'<circle cx="{tx + 44}" cy="240" r="30" fill="{GREEN}"/>\n'
    body += bar(tx + 130, tx + 330, 240, 44, "#B9BEBB")
    return svg(1024, body, defs)


def tray_i(n):
    # on: solid track with a knocked-out knob; off: 1 px outline with a solid knob
    if 22 == n:
        on = "M7 2h8a4 4 0 0 1 0 8H7a4 4 0 0 1 0-8z M15 4a2 2 0 1 1 0 4a2 2 0 1 1 0-4z"
        off = ('<rect x="3.5" y="12.5" width="15" height="7" rx="3.5" fill="none" stroke="#000" stroke-width="1"/>'
               '<circle cx="7" cy="16" r="2" fill="#000"/>')
    else:
        on = "M5 1h6a3 3 0 0 1 0 6H5a3 3 0 0 1 0-6z M11 2a2 2 0 1 1 0 4a2 2 0 1 1 0-4z"
        off = ('<rect x="2.5" y="9.5" width="11" height="5" rx="2.5" fill="none" stroke="#000" stroke-width="1"/>'
               '<circle cx="5" cy="12" r="2" fill="#000"/>')
    return svg(n, f'<path d="{on}" fill="#000" fill-rule="evenodd"/>\n{off}\n')


if __name__ == "__main__":
    OUT = sys.argv[1]
    files = {
        "alt-e.svg": alt_e(), "alt-f.svg": alt_f(), "alt-g.svg": alt_g(),
        "alt-h.svg": alt_h(), "alt-i.svg": alt_i2(),
    }
    for x, fn in (("e", tray_e), ("f", tray_f), ("g", tray_g), ("h", tray_h), ("i", tray_i)):
        files[f"alt-{x}-tray-22.svg"] = fn(22)
        files[f"alt-{x}-tray-16.svg"] = fn(16)
    os.makedirs(OUT, exist_ok=True)
    for name, data in files.items():
        with open(os.path.join(OUT, name), "w") as fh:
            fh.write(data)
    print("ok")
