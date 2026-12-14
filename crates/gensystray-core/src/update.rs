// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Is a newer gensystray out? Versions, their order, and release tags.
//!
//! Pure: the shell fetches the listing (once a day, unless `update_check = false`), keeps the
//! versions of its release tags, and the core shows what [`newer`] finds as a menu entry.

use std::cmp::Ordering;

/// A prerelease stage, in release order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Alpha,
    Beta,
    Rc,
}

/// `x.y.z` or `x.y.z-alpha.N` / `-beta.N` / `-rc.N`, the versions gensystray is released as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// `None` for a release; a prerelease comes before the release of the same `x.y.z`.
    pub pre: Option<(Stage, u32)>,
}

impl Version {
    /// Parses `3.0.0`, `v3.0.0-alpha.4` (a leading `v` is allowed); anything else is `None`.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.strip_prefix('v').unwrap_or(s);
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut nums = core.split('.').map(number);
        let (major, minor, patch) = (nums.next()??, nums.next()??, nums.next()??);
        if nums.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => None,
            Some(p) => {
                let (stage, n) = p.split_once('.')?;
                let stage = match stage {
                    "alpha" => Stage::Alpha,
                    "beta" => Stage::Beta,
                    "rc" => Stage::Rc,
                    _ => return None,
                };
                Some((stage, number(n)?))
            }
        };
        Some(Version { major, minor, patch, pre })
    }

    /// A release tag: `v` and a version, written exactly as [`Display`](std::fmt::Display) writes
    /// it, so `v3.01.0` or `3.1.0` is not one.
    pub fn from_tag(tag: &str) -> Option<Version> {
        let rest = tag.strip_prefix('v')?;
        Version::parse(rest).filter(|v| v.to_string() == rest)
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

/// Digits only (no sign, no spaces), as `u32`.
fn number(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then(
            match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            },
        )
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        match self.pre {
            None => Ok(()),
            Some((stage, n)) => {
                let s = match stage {
                    Stage::Alpha => "alpha",
                    Stage::Beta => "beta",
                    Stage::Rc => "rc",
                };
                write!(f, "-{s}.{n}")
            }
        }
    }
}

/// The newest of `releases` that is newer than `current`. A prerelease build is offered every
/// newer version; a release build is offered newer releases only, never a prerelease.
pub fn newer(current: &Version, releases: &[Version]) -> Option<Version> {
    releases.iter().copied().filter(|v| v > current && (current.is_prerelease() || !v.is_prerelease())).max()
}

/// Where a release's notes and downloads are.
const RELEASE_PAGE: &str = "https://github.com/dardevelin/gensystray/releases/tag/";

/// A newer version, as the menu shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: Version,
    /// How this installation upgrades, when the shell can tell (for example
    /// `brew upgrade --cask gensystray@alpha`).
    pub how: Option<String>,
}

impl Update {
    /// The release page. Made from the parsed version, so it names the tag the version came from
    /// (tags are accepted only in their canonical form, see [`Version::from_tag`]).
    pub fn url(&self) -> String {
        format!("{RELEASE_PAGE}v{}", self.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|| panic!("{s}"))
    }

    #[test]
    fn versions_parse_and_print_back() {
        for s in ["3.0.0", "3.0.0-alpha.4", "3.1.2-beta.1", "10.0.0-rc.12"] {
            assert_eq!(v(s).to_string(), s);
        }
        assert_eq!(v("v3.0.0-alpha.4"), v("3.0.0-alpha.4"));
        for bad in
            ["", "3", "3.0", "3.0.0.0", "3.0.0-", "3.0.0-alpha", "3.0.0-dev.1", "3.0.0-alpha.x", "+3.0.0", "3.0.-1"]
        {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn versions_order_like_releases() {
        let order = [
            "2.6.0",
            "3.0.0-alpha.1",
            "3.0.0-alpha.2",
            "3.0.0-alpha.10",
            "3.0.0-beta.1",
            "3.0.0-rc.1",
            "3.0.0",
            "3.0.1-alpha.1",
            "3.0.1",
            "3.1.0",
            "10.0.0",
        ];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
    }

    #[test]
    fn only_a_canonical_tag_names_a_release() {
        assert_eq!(Version::from_tag("v3.0.0-alpha.4"), Some(v("3.0.0-alpha.4")));
        assert_eq!(Version::from_tag("v3.1.0"), Some(v("3.1.0")));
        for bad in ["3.1.0", "v3.01.0", "v03.1.0", "vv3.1.0", "v3.1.0-alpha.01", "v3.1.0 ", "V3.1.0", "nightly", ""] {
            assert_eq!(Version::from_tag(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_prerelease_is_offered_every_newer_version_and_a_release_only_releases() {
        let releases = ["3.0.1-alpha.1", "3.0.0", "3.0.0-alpha.4", "2.6.0"].map(v);
        assert_eq!(newer(&v("3.0.0-alpha.3"), &releases), Some(v("3.0.1-alpha.1")));
        assert_eq!(newer(&v("2.6.0"), &releases), Some(v("3.0.0")), "a release build skips prereleases");
        assert_eq!(newer(&v("3.0.0"), &releases), None);
        assert_eq!(newer(&v("3.0.1-alpha.1"), &releases), None, "nothing newer than the newest");
        assert_eq!(newer(&v("3.0.0-alpha.3"), &[]), None);
    }

    #[test]
    fn the_release_page_is_the_tag_of_the_version() {
        let u = Update { version: v("3.0.0-alpha.5"), how: None };
        assert_eq!(u.url(), "https://github.com/dardevelin/gensystray/releases/tag/v3.0.0-alpha.5");
    }
}
