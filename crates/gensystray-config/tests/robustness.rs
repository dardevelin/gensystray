// SPDX-License-Identifier: GPL-3.0-only
//! Property: no input makes the parser, the validator or `migrate` panic, and `migrate` output always
//! loads when its input did. Inputs: every example config, mutated many times by a deterministic PRNG.

use gensystray_config::{load, migrate::migrate};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n.max(1) as u64)).unwrap_or(0)
    }
}

const PIECES: &[&str] = &[
    "{",
    "}",
    "[",
    "]",
    "\"",
    "'",
    "=",
    ";",
    ",",
    "\n",
    "<<EOD\n",
    "\nEOD",
    "/*",
    "*/",
    "#",
    "on exit ",
    "{value}",
    "$(",
    "`",
    "\\",
    "é",
    "item \"x\" {",
    "live {",
    "refresh = 0s",
    "global.",
];

fn mutate(src: &str, rng: &mut Rng) -> String {
    let mut b: Vec<char> = src.chars().collect();
    for _ in 0..=rng.below(6) {
        let at = rng.below(b.len() + 1);
        match rng.below(3) {
            0 if !b.is_empty() => {
                let end = (at + rng.below(8)).min(b.len());
                b.drain(at.min(end)..end);
            }
            1 => {
                let piece = PIECES[rng.below(PIECES.len())];
                for (i, c) in piece.chars().enumerate() {
                    b.insert((at + i).min(b.len()), c);
                }
            }
            _ => {
                if !b.is_empty() {
                    let from = rng.below(b.len());
                    let c = b[from];
                    b.insert(at.min(b.len()), c);
                }
            }
        }
    }
    b.into_iter().collect()
}

#[test]
fn mutated_examples_never_panic() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut cases = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "cfg") {
            continue;
        }
        let src = std::fs::read_to_string(&p).unwrap();
        for _ in 0..400 {
            let m = mutate(&src, &mut rng);
            let (cfg, _) = load(&m);
            if let Ok(out) = migrate(&m)
                && cfg.is_some()
            {
                assert!(load(&out.text).0.is_some(), "migrate broke a valid config:\n{m}\n---\n{}", out.text);
            }
            cases += 1;
        }
    }
    assert!(cases > 1000);
}
