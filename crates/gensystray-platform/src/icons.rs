// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Turns a model [`Icon`] into something a backend can load: an existing file, a theme name, or
//! pixels drawn by gensystray.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gensystray_core::{Icon, Image};

/// An icon a backend can draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// An image file that exists.
    File(PathBuf),
    /// A freedesktop icon-theme name.
    Theme(String),
    /// Pixels drawn by gensystray (a chart).
    Image(Arc<Image>),
}

/// `ARGB32` in network byte order, as `StatusNotifierItem`'s `IconPixmap` carries it; a template
/// image gets [`Image::TEMPLATE_TINT`].
pub fn argb(img: &Image) -> Vec<u8> {
    img.tinted(Image::TEMPLATE_TINT).as_chunks::<4>().0.iter().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect()
}

/// The image as a PNG file in memory (8-bit RGBA, stored without compression: a 44×44 chart is
/// 8 KB), for platforms that load images from encoded data.
pub fn png(img: &Image) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend(u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    let (w, h) = (img.width as usize, img.height as usize);
    // each row: filter type 0, then the pixels
    let mut raw = Vec::with_capacity(h * (w * 4 + 1));
    for row in img.rgba.chunks_exact(w * 4).take(h) {
        raw.push(0);
        raw.extend(row);
    }
    // zlib: header, stored deflate blocks of at most 65535 bytes, Adler-32
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        let len = u16::try_from(b.len()).unwrap_or(u16::MAX);
        z.extend(len.to_le_bytes());
        z.extend((!len).to_le_bytes());
        z.extend(*b);
    }
    if blocks.is_empty() {
        z.extend([1, 0, 0, 0xff, 0xff]);
    }
    z.extend(adler32(&raw).to_be_bytes());
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(img.width.to_be_bytes());
    ihdr.extend(img.height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, *b"IHDR", &ihdr);
    chunk(&mut out, *b"IDAT", &z);
    chunk(&mut out, *b"IEND", &[]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// Finds an installed data file ([`DEFAULT_ICON`], [`ERROR_ICON`]).
///
/// Search order: beside the running executable, `<exe>/../share/gensystray`, the build-time
/// `GENSYSTRAY_DATADIR`, `/usr/share/gensystray`, `/usr/local/share/gensystray`, and on macOS the app
/// bundle's `Resources`.
pub fn data_file(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
        dirs.push(dir.join("../share/gensystray"));
        dirs.push(dir.join("../Resources"));
    }
    if let Some(d) = option_env!("GENSYSTRAY_DATADIR") {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(PathBuf::from("/usr/share/gensystray"));
    dirs.push(PathBuf::from("/usr/local/share/gensystray"));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// The built-in tray icon. macOS: a template image (black + alpha, `@2x`) that the menu bar recolours
/// for light and dark mode. Linux: a colour tile, because trays there do not recolour images.
/// The names differ from v2's `gensystray_default.png`, so an installed v2 never supplies them.
#[cfg(target_os = "macos")]
pub const DEFAULT_ICON: &str = "gensystray-trayTemplate@2x.png";
/// The built-in error icon (see [`DEFAULT_ICON`]).
#[cfg(target_os = "macos")]
pub const ERROR_ICON: &str = "gensystray-trayErrorTemplate@2x.png";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_ICON: &str = "gensystray-tray.png";
#[cfg(not(target_os = "macos"))]
pub const ERROR_ICON: &str = "gensystray-tray-error.png";

/// Icons compiled into the binary, so a bare `cargo install` has them too.
#[cfg(target_os = "macos")]
const EMBEDDED: &[(&str, &[u8])] = &[
    (DEFAULT_ICON, include_bytes!("../../../assets/v3/tray/macos/trayTemplate@2x.png")),
    (ERROR_ICON, include_bytes!("../../../assets/v3/tray/macos/trayErrorTemplate@2x.png")),
];
#[cfg(not(target_os = "macos"))]
const EMBEDDED: &[(&str, &[u8])] = &[
    (DEFAULT_ICON, include_bytes!("../../../assets/v3/tray/linux/gensystray-tray-48.png")),
    (ERROR_ICON, include_bytes!("../../../assets/v3/tray/linux/gensystray-tray-error-48.png")),
];

/// An installed data file, else the embedded copy written once to the private runtime directory.
pub fn asset(name: &str) -> Option<PathBuf> {
    if let Some(p) = data_file(name) {
        return Some(p);
    }
    let bytes = EMBEDDED.iter().find(|(n, _)| *n == name)?.1;
    let dir = crate::runner::private_dir().ok()?.join("icons");
    let path = dir.join(name);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64) {
        return Some(path);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let tmp = dir.join(format!(".{name}.{}", std::process::id()));
    std::fs::write(&tmp, bytes).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    Some(path)
}

fn error_icon(user: Option<&str>) -> Resolved {
    if let Some(p) = user.map(Path::new).filter(|p| p.is_file()) {
        return Resolved::File(p.to_path_buf());
    }
    asset(ERROR_ICON).map_or_else(|| Resolved::Theme("dialog-error".into()), Resolved::File)
}

/// Resolves following the v2 chain: a missing file falls back to the error icon.
pub fn resolve(icon: &Icon) -> Resolved {
    match icon {
        Icon::Default => {
            asset(DEFAULT_ICON).map_or_else(|| Resolved::Theme("application-x-executable".into()), Resolved::File)
        }
        Icon::File(p) if Path::new(p).is_file() => Resolved::File(PathBuf::from(p)),
        Icon::File(_) => error_icon(None),
        // the built-in icons by name, so `icon = "gensystray"` works without an installed theme (issue #3);
        // the `.png` names are the files v2 installed, which many v2 configs name
        Icon::Theme(n) if matches!(n.as_str(), "gensystray" | "gensystray_default" | "gensystray_default.png") => {
            resolve(&Icon::Default)
        }
        Icon::Theme(n) if n == "gensystray_error.png" => error_icon(None),
        // v2 rule: a bare image file name is looked for beside the binary and in the data folders
        Icon::Theme(n) if is_image_name(n) => data_file(n).map_or_else(|| error_icon(None), Resolved::File),
        Icon::Theme(n) => Resolved::Theme(n.clone()),
        Icon::Error(user) => error_icon(user.as_deref()),
        Icon::Image(img) => Resolved::Image(Arc::clone(img)),
    }
}

fn is_image_name(n: &str) -> bool {
    let lower = n.to_ascii_lowercase();
    [".png", ".svg", ".xpm", ".ico", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_gensystray_is_the_built_in_icon() {
        // issue #3: `icon = "gensystray"` must not depend on an installed icon theme
        assert_eq!(resolve(&Icon::Theme("gensystray".into())), resolve(&Icon::Default));
        assert_eq!(resolve(&Icon::Theme("gensystray_default.png".into())), resolve(&Icon::Default), "v2's name");
        assert_eq!(resolve(&Icon::Theme("firefox".into())), Resolved::Theme("firefox".into()));
        assert_eq!(
            resolve(&Icon::Theme("not-installed-anywhere.png".into())),
            error_icon(None),
            "a missing v2 data file shows the error icon, as a missing file does"
        );
    }

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(crc32(b"IEND"), 0xae42_6082, "the IEND chunk's CRC every PNG ends with");
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    }

    #[test]
    fn a_png_has_the_signature_the_size_and_the_end() {
        let img = Image { width: 3, height: 2, rgba: vec![7; 24], template: false };
        let png = png(&img);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[16..24], &[0, 0, 0, 3, 0, 0, 0, 2]);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn a_template_pixmap_is_tinted_and_in_argb_order() {
        let img = Image { width: 1, height: 1, rgba: vec![0, 0, 0, 200], template: true };
        let [r, g, b] = Image::TEMPLATE_TINT;
        assert_eq!(argb(&img), [200, r, g, b]);
        let colored = Image { template: false, rgba: vec![1, 2, 3, 4], ..img };
        assert_eq!(argb(&colored), [4, 1, 2, 3]);
    }
}
