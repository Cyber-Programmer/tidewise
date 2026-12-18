#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_core::block_device::{NAME_CHARS, clean_text, parse_dev_number, parse_udev_data};

// What udev and sysfs say about a drive (WBS 9.4), which whoever formatted a stick can choose. No panic; every text
// that is cleaned for the screen has no control character, no edge or double space and at most NAME_CHARS characters;
// a device number that was read writes back to itself.
fuzz_target!(|data: &[u8]| {
    let udev = parse_udev_data(data);
    for text in [udev.label, udev.bus, udev.vendor, udev.model]
        .into_iter()
        .flatten()
    {
        if let Some(clean) = clean_text(&text) {
            assert!(clean.chars().count() <= NAME_CHARS);
            assert!(!clean.chars().any(char::is_control));
            assert_eq!(clean.trim(), clean);
            assert!(!clean.contains("  "));
        }
    }
    if let Some((major, minor)) = parse_dev_number(data) {
        assert_eq!(
            parse_dev_number(format!("{major}:{minor}\n").as_bytes()),
            Some((major, minor))
        );
    }
});
