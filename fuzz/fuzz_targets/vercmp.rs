#![no_main]

use std::cmp::Ordering;

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::vercmp;

// pacman's version comparison, ported. The two versions are split at the first newline. No panic, a version equals
// itself, and swapping the two turns the answer round.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (a, b) = text.split_once('\n').unwrap_or((&text, ""));
    assert_eq!(vercmp(a, a), Ordering::Equal);
    assert_eq!(vercmp(b, b), Ordering::Equal);
    assert_eq!(vercmp(a, b), vercmp(b, a).reverse());
});
