# gensystray v3 icons ("live dot")

This folder holds the v3 icon set, which uses direction F from `assets/logo-v3/alt/`. The
app icon is a flat white menu card on a green tile. One row has a green status dot, which
stands for a live item. The tray glyph is the outline of that card, with the dot in a
notch at the top right. In the error state, an exclamation mark replaces the dot.
`preview.png` shows every file at real size and with 4x zooms.

## Files and where they are used

| File | Use |
|---|---|
| `app/gensystray.svg` | App icon source (1024 grid, 824 px tile). Use it for the Linux desktop file icon (`hicolor/scalable/apps`). |
| `app/gensystray-{16,32,64,128,256,512,1024}.png` | App icon PNGs (Linux `hicolor/<n>x<n>/apps`, README, website). 16 and 32 are drawn separately on the pixel grid. From 64 up they are renders of the SVG. |
| `app/gensystray.icns` | macOS app bundle icon (`GenSysTray.app/Contents/Resources`, `CFBundleIconFile`). Built with `iconutil` from the standard `icon_16x16` … `icon_512x512@2x` iconset names. |
| `tray/macos/trayTemplate.png`, `trayTemplate@2x.png` | macOS menu bar icon, 22 px and 44 px. These are template images: black and alpha only (grey+alpha PNG). Load them with `setTemplate:YES` (the `Template` suffix also does this for `NSImage imageNamed:`). macOS then draws them dark on a light menu bar and white on a dark one. The 44 px file is drawn natively (3 px strokes with round ends). It is not an upscaled copy of the 22 px file. |
| `tray/macos/trayErrorTemplate.png`, `trayErrorTemplate@2x.png` | macOS menu bar icon for the error state (for example, a config parse failure). It has the same card, with an exclamation mark in place of the dot. |
| `tray/macos/trayTemplate.svg`, `trayErrorTemplate.svg` | The 22 px sources of the template images. |
| `tray/linux/gensystray-tray.svg`, `gensystray-tray-{16,22,24,32,48}.png` | Linux tray icon in colour: a green tile with the white card glyph and dot. Linux trays do not recolour PNGs, so this icon stays visible on light and dark panels. The 16, 22 and 24 px files are drawn separately on the pixel grid. 32 is the 16 px design at 2x, and 48 is the 24 px design at 2x. The SVG is the 22 px design. |
| `tray/linux/gensystray-tray-error.svg`, `gensystray-tray-error-{16,22,24,32,48}.png` | Linux tray icon in colour for the error state: a red tile, with an exclamation mark in place of the dot. |
| `tray/linux/gensystray-symbolic.svg`, `gensystray-error-symbolic.svg` | freedesktop symbolic icons for themes that recolour tray icons (`hicolor/symbolic/apps`). The paths use fill `#bebebe` on a 16 px grid. In the error icon, the exclamation mark has `class="error"` (fill `#cc0000`), so GTK draws it in the theme's error colour. |
| `preview.png` | Review sheet. It shows the app icon sizes, the template glyphs on a light and a dark macOS menu bar (recoloured as macOS does), and the Linux colour and symbolic icons on a light and a dark panel. Normal and error are side by side, with zooms. |

The 16 px tray designs on a small grid are 2 px frames with 1 px rows. All straight edges
lie on whole pixels, so the 16 and 22 px PNGs are crisp. Only the round dot has
anti-aliased edges.

## Colours

| Colour | Hex | Use |
|---|---|---|
| Green | `#1D9E75` | App tile, live dot, Linux tray tile. This is the highlighted-row green of the shipped 2.x icon. |
| Pale green | `#E1F5EE` | Halo around the live dot (from the shipped icon) |
| White | `#FFFFFF` | Menu card, Linux tray glyph |
| Graphite | `#2F3A3C` | Live row line |
| Grey | `#BCC4C1` | Plain rows and dots (1024 design) |
| Grey, small | `#A3AEAA` | Plain rows in the hinted 16 and 32 px app icons |
| Red | `#D9534F` | Linux tray tile, error state |
| Symbolic | `#bebebe`, error mark `#cc0000` | freedesktop symbolic icons (the theme replaces these colours) |

The tile has a hairline edge of black at 10 %. The set has no gradients and no shadows.

## Regenerate

The generator is not in the repo. It is in the session scratchpad:

```sh
sh /private/tmp/claude-501/s/890303001936/scratchpad/logo/alt/render_v3.sh
```

`gen_v3.py` writes the SVGs. It reuses `alt_f()` from `gen.py`, the generator for
directions E to I. `render_v3.sh` renders the PNGs with `rsvg-convert`, builds the icns
with `iconutil` (macOS only), and calls `preview_v3.py` to compose `preview.png` with
ImageMagick. Copy these four files into the repo (for example to `assets/v3/gen/`) if the
set must be rebuilt after the scratchpad is cleared.
