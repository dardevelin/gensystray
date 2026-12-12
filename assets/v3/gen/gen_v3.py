#!/usr/bin/env python3
"""gensystray v3 icon set (direction F "live dot"), SVG sources.

usage: gen_v3.py OUTDIR   (OUTDIR = assets/v3)
writes the app icon SVGs, macOS template glyph SVGs, Linux colour tray and symbolic SVGs.
render.sh in the same folder turns them into PNG / icns.
"""
import os, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gen  # noqa: E402  (direction E-I generator; reuse F)

GREEN = gen.GREEN        # #1D9E75, shipped highlight green
GREEN_P = gen.GREEN_P    # #E1F5EE
GRAPHITE = gen.GRAPHITE  # #2F3A3C
RED = "#D9534F"          # error tile
SYM = "#bebebe"          # freedesktop symbolic fill
LINE_SMALL = "#A3AEAA"   # plain rows, darker for the hinted small app icons


def svg(w, body, h=None, extra=""):
    h = h or w
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}"{extra}>\n'
            f"{body}</svg>\n")


# ---------------------------------------------------------------- app icon
def app_full():
    return gen.alt_f()


def app_small(n):
    """hinted app icon for 16 and 32 px (Finder list views, icns 16/32)"""
    if 32 == n:
        body = (f'<rect x="3" y="3" width="26" height="26" rx="6.5" fill="{GREEN}"/>\n'
                f'<rect x="8" y="8" width="16" height="16" rx="3" fill="#FFFFFF"/>\n'
                f'<rect x="11" y="11" width="2" height="2" fill="{LINE_SMALL}"/>'
                f'<rect x="15" y="11" width="6" height="2" fill="{LINE_SMALL}"/>\n'
                f'<rect x="11" y="15" width="2" height="2" fill="{GREEN}"/>'
                f'<rect x="15" y="15" width="7" height="2" fill="{GRAPHITE}"/>\n'
                f'<rect x="11" y="19" width="2" height="2" fill="{LINE_SMALL}"/>'
                f'<rect x="15" y="19" width="5" height="2" fill="{LINE_SMALL}"/>\n')
    else:
        body = (f'<rect x="1" y="1" width="14" height="14" rx="3.5" fill="{GREEN}"/>\n'
                f'<rect x="4" y="4" width="8" height="8" rx="1.5" fill="#FFFFFF"/>\n'
                f'<rect x="5" y="5" width="5" height="1" fill="{LINE_SMALL}"/>\n'
                f'<rect x="5" y="7" width="2" height="2" fill="{GREEN}"/>'
                f'<rect x="8" y="7" width="3" height="2" fill="{GRAPHITE}"/>\n'
                f'<rect x="5" y="10" width="4" height="1" fill="{LINE_SMALL}"/>\n')
    return svg(n, body)


# ---------------------------------------------------------------- template glyph (one colour)
# card outline with a notch at the top right; the notch holds the live dot (normal)
# or an exclamation mark (error). drawn natively for 16, 22 and 44 px.
def glyph_paths(n, error, fill="#000"):
    if 22 == n:
        card = ("M2 7a3 3 0 0 1 3-3h7v2H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-5h2v5"
                "a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3z M7 9h6v2H7z M7 13h8v2H7z")
        out = f'<path d="{card}" fill="{fill}"/>\n'
        if error:
            out += f'<path d="M16 1h3v5h-3z M16 7h3v3h-3z" fill="{fill}"/>\n'
        else:
            out += f'<circle cx="17.5" cy="5.5" r="3.5" fill="{fill}"/>\n'
        return out
    if 16 == n:
        card = ("M8 3H3A2 2 0 0 0 1 5V13A2 2 0 0 0 3 15H12A2 2 0 0 0 14 13V8H12V13H3V5H8Z"
                " M5 7h4v1H5z M5 10h6v1H5z")
        out = f'<path d="{card}" fill="{fill}"/>\n'
        if error:
            out += f'<path d="M11 0h3v4h-3z M11 5h3v2h-3z" fill="{fill}"/>\n'
        else:
            out += f'<circle cx="12.5" cy="3.5" r="2.5" fill="{fill}"/>\n'
        return out
    # 44 px (@2x of 22), native: 3 px strokes, round ends, concentric corners
    st = f'fill="none" stroke="{fill}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"'
    out = (f'<path d="M23.5 9.5H10A4.5 4.5 0 0 0 5.5 14V34A4.5 4.5 0 0 0 10 38.5H34'
           f'A4.5 4.5 0 0 0 38.5 34V23.5" {st}/>\n'
           f'<path d="M14.5 20.5H25.5 M14.5 27.5H30.5" {st}/>\n')
    if error:
        out += (f'<path d="M35 4V11" fill="none" stroke="{fill}" stroke-width="4" stroke-linecap="round"/>\n'
                f'<circle cx="35" cy="17.5" r="2.5" fill="{fill}"/>\n')
    else:
        out += f'<circle cx="35" cy="11" r="7" fill="{fill}"/>\n'
    return out


def template(n, error=False):
    return svg(n, glyph_paths(n, error))


# ---------------------------------------------------------------- Linux colour tray
def colour_tray(n, error=False):
    """green (or red) rounded tile with the white glyph; drawn natively for 16, 22, 24"""
    tile = RED if error else GREEN
    if 16 == n:
        body = f'<rect x="0" y="0" width="16" height="16" rx="3.5" fill="{tile}"/>\n'
        # solid white card with the notch, rows knocked out in the tile colour
        body += ('<path d="M3 5h5v3h4v5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z" fill="#FFFFFF"/>\n'
                 f'<path d="M4 9h4v1H4z M4 11h6v1H4z" fill="{tile}"/>\n')
        if error:
            body += '<path d="M11 1h2v3h-2z M11 5h2v2h-2z" fill="#FFFFFF"/>\n'
        else:
            body += '<circle cx="12" cy="4" r="2" fill="#FFFFFF"/>\n'
        return svg(16, body)
    o = (n - 16) // 2  # 22 -> 3, 24 -> 4: the 16 px template glyph, centred
    body = (f'<rect x="1" y="1" width="{n - 2}" height="{n - 2}" rx="5" fill="{tile}"/>\n'
            f'<g transform="translate({o} {o})">\n{glyph_paths(16, error, "#FFFFFF")}</g>\n')
    return svg(n, body)


# ---------------------------------------------------------------- Linux symbolic
def symbolic(error=False):
    paths = glyph_paths(16, error, SYM)
    if error:
        # the mark takes the theme's error colour (freedesktop symbolic stylesheet class)
        head, mark = paths.split("\n", 1)
        mark = mark.replace(f'fill="{SYM}"', 'class="error" fill="#cc0000"')
        paths = head + "\n" + mark
    return svg(16, paths)


if __name__ == "__main__":
    OUT = sys.argv[1]
    W = sys.argv[2]  # scratch dir for the per-size sources that are not shipped
    files = {
        "app/gensystray.svg": app_full(),
        "tray/macos/trayTemplate.svg": template(22),
        "tray/macos/trayErrorTemplate.svg": template(22, True),
        "tray/linux/gensystray-tray.svg": colour_tray(22),
        "tray/linux/gensystray-tray-error.svg": colour_tray(22, True),
        "tray/linux/gensystray-symbolic.svg": symbolic(),
        "tray/linux/gensystray-error-symbolic.svg": symbolic(True),
    }
    work = {
        "app-16.svg": app_small(16), "app-32.svg": app_small(32),
        "tpl-44.svg": template(44), "tpl-err-44.svg": template(44, True),
        "tpl-16.svg": template(16), "tpl-err-16.svg": template(16, True),
    }
    for n in (16, 22, 24):
        work[f"col-{n}.svg"] = colour_tray(n)
        work[f"col-err-{n}.svg"] = colour_tray(n, True)
    for base, group in ((OUT, files), (W, work)):
        for name, data in group.items():
            path = os.path.join(base, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w") as fh:
                fh.write(data)
    print("ok")
