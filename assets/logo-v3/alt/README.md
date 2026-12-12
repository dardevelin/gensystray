# gensystray alternative icon directions (E to I)

Five matte directions that move away from the shipped icon's dark terminal tile, glossy
pills and `>` prompt. All keep the shipped green `#1D9E75` (the highlighted row in
`assets/icons/gensystray.svg`) as the accent. Its pale tint `#E1F5EE` is the only other
shipped colour used. Each direction has an app icon (`alt-?.svg`, 1024 canvas, 824 px
superellipse tile like the macOS grid, flat fills, at most one soft shadow) and a
monochrome tray glyph drawn separately for each size (`alt-?-tray-22.svg`,
`alt-?-tray-16.svg`, `#000` on transparent, straight edges on whole pixels). Use the glyphs
as a macOS template image or a Linux symbolic icon. `png/` has the renders (1024, 256, 64,
tray 22, 22@2x, 16). `compare.png` puts them next to the shipped icon. The light menu bar
shows the black glyph and the dark bar the white one, at real size and at 4x zoom (16, then 22).

**E: dropdown sheet.** A thin graphite bar crosses the top of the tile. A white paper
card hangs under it from one point to the right of centre, like a menu that has just
opened from the tray. The middle row is the green highlight and the other rows are grey lines.
The card has the set's only soft drop shadow. Colours: tile `#F4F3EF`, bar `#2F3A3C`,
card `#FFFFFF`, rows `#BCC4C1`, highlight `#1D9E75` with a white line, shadow
`#1A2A26` at 16 %. Tray: the bar, a 2 px hang point and a solid card with
knocked-out rows. The card is offset to the right so that the glyph does not read as a bin.

**F: live dot.** A flat white menu card on a green tile. Each row starts with a dot. The
middle row's dot is green with a pale halo, and its line is darker: a live status item.
This direction has no shadow. Colours: tile `#1D9E75`, card `#FFFFFF`, plain dots and rows
`#BCC4C1`, live dot `#1D9E75`, halo `#E1F5EE`, live row `#2F3A3C`. Tray: an outlined card
with two rows. A solid dot sits in a notch at the top right, like a status badge.

**G: line art.** The menu is drawn only with even-weight outlines (34/1024) in one dark
green ink on a light tile: the card frame, two plain rows and the hovered row as an
outlined pill. There are no fills and no shading. Colours: tile `#F6F6F3`, ink `#136B50`
(a darker step of `#1D9E75`). Tray: frame and three rows with one stroke weight
(2 px at 22, 1 px at 16). The hovered row is shown as a dot and a line.

**H: monogram.** A geometric single-storey lowercase g. Its three horizontals are menu
rows: the top of the bowl, the bottom of the bowl, which runs a little past the stem like
a hovered item, and the descender. The stem has a flat Futura-like top. Flat green on
cream. Colours: tile `#F3EDDF`, g `#1D9E75` (stroke 84/1024). Tray: the same g with 2 px
square-capped strokes.

**I: toggle panel.** A small control panel: a green status dot with a label line, one
switch on (green) and one switch off. The tracks have a faint inner shade at the top and
the knobs have one soft shadow. Colours: tile `#ECEBE6`, on track `#1D9E75`, off track
`#D2D5D1`, knobs `#FFFFFF`, dot `#1D9E75` with halo `#E1F5EE`, label `#B9BEBB`, shading
black at 14 to 22 %. Tray: one solid "on" switch with a knocked-out knob and one outlined
"off" switch.

All light tiles have a 2/1024 hairline edge (black at 7 %, 10 % on F) so that they stay
visible on a white background. No direction uses a gradient.

## Best at 16 px

**F** works best in the menu bar. It has the most solid mass at 16 px: a card, two rows
and a separate dot, with 2 px gaps on whole pixels. Its silhouette is unlike the system
glyphs, and the dot carries the "live status" idea that sets gensystray apart. G is just as
crisp, but at 16 px it reads as a generic "list" or "notes" icon. H is the most
distinctive letterform, but at 16 px its g can read as a 9. I is crisp, but its two
switches look almost the same as the macOS Control Centre glyph in the same menu bar, so
avoid I as a tray icon. E is clear at 22 px, but at 16 px the bar, hang point and three
rows are dense.

As a full set, F (green tile, live dot) keeps the strongest link to the shipped colour.
E is the calmer alternative for the app icon, and F's glyph also fits E.

Generator: `gen.py` and `render.sh` live outside the repo in the session scratchpad
(`/private/tmp/claude-501/s/890303001936/scratchpad/logo/alt/`).
