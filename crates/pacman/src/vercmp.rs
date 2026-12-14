//! pacman's version comparison (`alpm_pkg_vercmp`), ported so the cache planner needs no program start: one
//! `/usr/bin/vercmp` run costs about half a millisecond and the Cleaner needs hundreds. Pure.
//!
//! `vercmp` is not promised to be a total order, so never give this to `sort_by`: pick the newest by repeated
//! comparison.

use std::cmp::Ordering;

/// Compares two versions (`[epoch:]pkgver[-pkgrel]`) as pacman does: `Less` means `a` is older than `b`.
pub fn vercmp(_a: &str, _b: &str) -> Ordering {
    Ordering::Equal
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const PAIRS: &str = include_str!("../../../tests/fixtures/pacman/vercmp-pairs.txt");

    /// The fixture's lines: `a`, `b`, and what the real `vercmp` answered.
    pub(crate) fn pairs() -> impl Iterator<Item = (&'static str, &'static str, Ordering)> {
        PAIRS
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                let words: Vec<&str> = line.split(' ').collect();
                let answer = match words[2] {
                    "<" => Ordering::Less,
                    "=" => Ordering::Equal,
                    ">" => Ordering::Greater,
                    other => panic!("not an answer: {other:?}"),
                };
                (words[0], words[1], answer)
            })
    }

    #[test]
    fn every_pair_is_answered_as_the_real_vercmp_did() {
        let wrong: Vec<_> = pairs()
            .filter(|(a, b, answer)| vercmp(a, b) != *answer)
            .collect();
        assert!(pairs().count() > 9000);
        assert!(
            wrong.is_empty(),
            "{} wrong, first: {:?}",
            wrong.len(),
            wrong.first()
        );
    }
}
