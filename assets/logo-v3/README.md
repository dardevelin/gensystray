# gensystray v3 logo concepts

Three modern takes on the hexagon logo from the 2.0 plans. Each concept has an app
icon (`concept-?.svg`, 1024 grid, 824 px plate with radius 185, like the macOS icon
template) and a monochrome tray glyph drawn for its pixel size (`concept-?-tray-22.svg`,
`concept-?-tray-16.svg`, `#000` on transparent, 2 px strokes with vertical edges on
whole pixels). Use the glyphs as a macOS template image or a Linux symbolic icon.
`png/` holds the renders (rsvg-convert). `preview.png` compares all three on light and dark.

**A: modernised hexagon.** This concept is the original mark without the black outlines
and bevels. The outer frame is one ring with concentric rounded corners. It is blue on
the left (`#3D7EF5`) and yellow on the right (`#FFC531`), split at the top and bottom
vertices like the original. The nested inner hexagon becomes a solid isometric cube in ink
tones (`#3A4560` top, `#1F273A` left, `#121829` right). The plate is light grey
(`#FAFBFC` to `#E7EAEF`). Tray glyph: hexagon ring with a solid centre hexagon.

**B: hexagon and menu.** This concept puts the "one click away" idea inside the hexagon.
The ring is thinner, blue (`#4F8CFF`) and yellow (`#FFC531`). Inside are three menu rows:
the middle row is highlighted in yellow and has an ink `>` prompt (`#121829`). The plate is
a dark navy gradient (`#1B2439` to `#0D1220`). Tray glyph: hexagon with `>_` (22 px) or `>` (16 px).

**C: split hexagon (recommended).** The hexagon splits into two bold halves with round
caps. The halves read as code brackets `‹ ›` around a solid white hexagon, the live item.
Colours: blue `#4F8CFF`, yellow `#FFC531`, white `#FFFFFF`, and a deep navy plate
(`#18203A` to `#0B0F1C`).

**Recommendation: C.** It has the fewest shapes, so it stays clear from 1024 px down to the
16 px tray. It keeps the owner's hexagon and blue/yellow identity. The brackets and the
centre hexagon also say "scripts and live status" without words. Both the colour icon and
the tray glyph are recognisable at the smallest size. A is the safe choice if the owner
wants to stay closest to the original. B tells the most, but its menu rows turn to mush at 64 px.
