#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::{parse_clean_method, parse_sl};

// What a clean reads to follow `CleanMethod` (review 8.1 R-01): `pacman-conf CleanMethod` and `pacman -Sl`. No panic,
// and a list that parses has one package a line, with a name and a version that hold no space.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = parse_clean_method(&text);
    if let Ok(list) = parse_sl(&text) {
        assert_eq!(list.len(), text.lines().count());
        for (name, version) in list {
            assert!(!name.is_empty() && !name.contains(' '));
            assert!(!version.is_empty() && !version.contains(' '));
        }
    }
});
