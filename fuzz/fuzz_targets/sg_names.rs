#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(names) = tidewise_pacman::parse_group_names(text) else {
        return;
    };
    // Every name is a line of the input, valid, and listed once; the first appearances keep their order.
    let mut first_seen: Vec<&str> = Vec::new();
    if !text.is_empty() {
        let body = text.strip_suffix('\n').unwrap_or(text);
        for line in body.split('\n') {
            if !first_seen.contains(&line) {
                first_seen.push(line);
            }
        }
    }
    assert_eq!(names, first_seen);
    assert!(
        names
            .iter()
            .all(|name| tidewise_names::is_valid_package_name(name))
    );
});
