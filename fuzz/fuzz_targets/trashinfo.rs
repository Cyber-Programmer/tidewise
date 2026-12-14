#![no_main]

use std::path::Component;

use libfuzzer_sys::fuzz_target;
use tidewise_core::trashinfo::parse_trashinfo;

// A `.trashinfo` file, which anything running as the user can write. No panic; an accepted one starts with the header
// and gives a path with no NUL and no `..`, and a date in range.
fuzz_target!(|data: &[u8]| {
    if let Ok(info) = parse_trashinfo(data) {
        assert!(data.starts_with(b"[Trash Info]"));
        assert!(!info.path.as_os_str().is_empty());
        assert!(!info.path.as_os_str().as_encoded_bytes().contains(&0));
        assert!(
            info.path
                .components()
                .all(|part| part != Component::ParentDir)
        );
        if let Some(date) = info.deleted {
            assert!((1..=12).contains(&date.month) && (1..=31).contains(&date.day));
            assert!(date.hour < 24 && date.minute < 60 && date.second <= 60);
        }
    }
});
