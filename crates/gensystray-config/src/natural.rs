// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Natural order: digit runs compare by value, so `file2` sorts before `file10`.
//!
//! Text runs compare case-insensitively first, then by bytes, so the order is total and stable
//! (`a` < `B` < `b`). Equal values with different leading zeros order by length (`1` < `01`).

use std::cmp::Ordering;

/// Compares `a` and `b` in natural order. This is a total order.
pub fn cmp(left: &str, right: &str) -> Ordering {
    let (mut x, mut y) = (left.as_bytes(), right.as_bytes());
    loop {
        match (x.first(), y.first()) {
            (None, None) => return left.cmp(right),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(cx), Some(cy)) if cx.is_ascii_digit() && cy.is_ascii_digit() => {
                let (dx, rx) = split_run(x, true);
                let (dy, ry) = split_run(y, true);
                let order = cmp_digits(dx, dy);
                if order != Ordering::Equal {
                    return order;
                }
                (x, y) = (rx, ry);
            }
            _ => {
                let (tx, rx) = split_run(x, false);
                let (ty, ry) = split_run(y, false);
                let order = tx.to_ascii_lowercase().cmp(&ty.to_ascii_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                (x, y) = (rx, ry);
            }
        }
    }
}

/// Splits off the leading run of digits (`digits`) or non-digits.
fn split_run(s: &[u8], digits: bool) -> (&[u8], &[u8]) {
    let n = s.iter().take_while(|b| b.is_ascii_digit() == digits).count();
    s.split_at(n)
}

/// Compares digit runs by value without overflow: strip zeros, then length, then digits.
fn cmp_digits(a: &[u8], b: &[u8]) -> Ordering {
    let strip = |s: &[u8]| -> usize { s.iter().take_while(|&&c| c == b'0').count() };
    let (ta, tb) = (&a[strip(a)..], &b[strip(b)..]);
    ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Rng;

    #[test]
    fn numbers_sort_by_value() {
        let mut v = vec!["file10", "file2", "file1", "file100", "File3"];
        v.sort_by(|a, b| cmp(a, b));
        assert_eq!(v, ["file1", "file2", "File3", "file10", "file100"]);
    }

    #[test]
    fn huge_numbers_do_not_overflow() {
        assert_eq!(cmp("a99999999999999999999999", "a100000000000000000000000"), Ordering::Less);
    }

    #[test]
    fn total_order_on_samples() {
        let s = ["", "a", "A", "a1", "a01", "a1b", "a10", "b", "B", "1", "01", "001a", "é", "a-1", "a 1", "z9z"];
        for x in s {
            assert_eq!(cmp(x, x), Ordering::Equal);
            for y in s {
                assert_eq!(cmp(x, y), cmp(y, x).reverse(), "{x:?} {y:?}");
                assert_eq!(cmp(x, y) == Ordering::Equal, x == y, "{x:?} {y:?}");
                for z in s {
                    if cmp(x, y) == Ordering::Less && cmp(y, z) == Ordering::Less {
                        assert_eq!(cmp(x, z), Ordering::Less, "{x:?} {y:?} {z:?}");
                    }
                }
            }
        }
    }

    fn word(rng: &mut Rng) -> String {
        rng.word(&['a', 'B', 'b', '0', '1', '9', ' ', '-', 'é'], 6)
    }

    /// Property (c): `cmp` is a total order on random strings: reflexive, antisymmetric,
    /// transitive, and equal only for equal strings.
    #[test]
    fn order_laws_hold_on_random_strings() {
        let mut rng = Rng::new(42);
        for _ in 0..20_000 {
            let (x, y, z) = (word(&mut rng), word(&mut rng), word(&mut rng));
            assert_eq!(cmp(&x, &x), Ordering::Equal);
            assert_eq!(cmp(&x, &y), cmp(&y, &x).reverse(), "{x:?} {y:?}");
            assert_eq!(cmp(&x, &y) == Ordering::Equal, x == y, "{x:?} {y:?}");
            if cmp(&x, &y) != Ordering::Greater && cmp(&y, &z) != Ordering::Greater {
                assert_ne!(cmp(&x, &z), Ordering::Greater, "{x:?} {y:?} {z:?}");
            }
        }
    }
}
