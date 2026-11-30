#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_core::proc_locks::{dev_numbers, parse_locks};

// The app reads `/proc/locks` (decision 0013). Whatever it holds: no panic, at most one holder a line, and each one
// found is really written on a line as an exclusive flock with those numbers.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let found = parse_locks(&text);
    assert!(found.len() <= text.lines().count());
    for held in &found {
        assert!(text.lines().any(|line| {
            let words: Vec<_> = line.split_ascii_whitespace().collect();
            words.get(1) == Some(&"FLOCK")
                && words.get(3) == Some(&"WRITE")
                && words.get(4).and_then(|pid| pid.parse().ok()) == Some(held.pid)
        }));
    }
    // The device split is total.
    let number = found.first().map_or(0, |held| held.inode);
    let _ = dev_numbers(number);
});
