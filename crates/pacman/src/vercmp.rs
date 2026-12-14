//! pacman's version comparison (`alpm_pkg_vercmp`), ported so the cache planner needs no program start: one
//! `/usr/bin/vercmp` run costs about half a millisecond and the Cleaner needs hundreds. Pure.
//!
//! `vercmp` is not promised to be a total order, so never give this to `sort_by`: pick the newest by repeated
//! comparison.

use std::cmp::Ordering;

/// Compares two versions (`[epoch:]pkgver[-pkgrel]`) as pacman does: `Less` means `a` is older than `b`.
///
/// The epoch decides first (none means 0), then `pkgver`, then `pkgrel`, and `pkgrel` only when both have one.
pub fn vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (a_epoch, a_version, a_release) = split_evr(a);
    let (b_epoch, b_version, b_release) = split_evr(b);
    compare_part(a_epoch, b_epoch)
        .then_with(|| compare_part(a_version, b_version))
        .then_with(|| match (a_release, b_release) {
            (Some(a), Some(b)) => compare_part(a, b),
            _ => Ordering::Equal,
        })
}

/// Splits `epoch:version-release` as libalpm does. An epoch is digits (or nothing) before a `:`; the release is what
/// follows the last `-`.
fn split_evr(evr: &str) -> (&str, &str, Option<&str>) {
    let (digits, rest) = split_run(evr.as_bytes(), |byte| byte.is_ascii_digit());
    let (epoch, version) = match rest.split_first() {
        Some((b':', after)) if !digits.is_empty() => (digits, after),
        Some((b':', after)) => (&b"0"[..], after),
        _ => (&b"0"[..], evr.as_bytes()),
    };
    // Both are cut at ASCII bytes of a `str`, so they are still UTF-8.
    let epoch = std::str::from_utf8(epoch).unwrap_or("0");
    let version = std::str::from_utf8(version).unwrap_or("");
    match version.rsplit_once('-') {
        Some((version, release)) => (epoch, version, Some(release)),
        None => (epoch, version, None),
    }
}

/// The longest start of `text` whose bytes all pass `keep`, and the rest.
fn split_run(text: &[u8], keep: impl Fn(u8) -> bool) -> (&[u8], &[u8]) {
    let end = text
        .iter()
        .position(|&byte| !keep(byte))
        .unwrap_or(text.len());
    text.split_at_checked(end).unwrap_or((text, &[]))
}

/// libalpm's `rpmvercmp`: the two texts are read as runs of digits and runs of letters, with anything else only
/// separating them.
fn compare_part(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while !a.is_empty() && !b.is_empty() {
        let (a_separators, a_after) = split_run(a, |byte| !byte.is_ascii_alphanumeric());
        let (b_separators, b_after) = split_run(b, |byte| !byte.is_ascii_alphanumeric());
        (a, b) = (a_after, b_after);
        let (Some(&first), false) = (a.first(), b.is_empty()) else {
            break;
        };
        // A longer separator is newer, whatever follows it.
        if a_separators.len() != b_separators.len() {
            return a_separators.len().cmp(&b_separators.len());
        }
        let numeric = first.is_ascii_digit();
        let kind = |byte: u8| {
            if numeric {
                byte.is_ascii_digit()
            } else {
                byte.is_ascii_alphabetic()
            }
        };
        let (a_segment, a_rest) = split_run(a, kind);
        let (b_segment, b_rest) = split_run(b, kind);
        // The other side starts with the other kind: a number is newer than letters.
        if b_segment.is_empty() {
            return if numeric {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let order = if numeric {
            let (_, a_digits) = split_run(a_segment, |byte| byte == b'0');
            let (_, b_digits) = split_run(b_segment, |byte| byte == b'0');
            a_digits
                .len()
                .cmp(&b_digits.len())
                .then_with(|| a_digits.cmp(b_digits))
        } else {
            a_segment.cmp(b_segment)
        };
        if order != Ordering::Equal {
            return order;
        }
        (a, b) = (a_rest, b_rest);
    }
    // Leftovers: letters never beat nothing; anything else does.
    match (a.first(), b.first()) {
        (None, None) => Ordering::Equal,
        (None, Some(next)) if !next.is_ascii_alphabetic() => Ordering::Less,
        (Some(next), _) if next.is_ascii_alphabetic() => Ordering::Less,
        _ => Ordering::Greater,
    }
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
