#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(list) = tidewise_pacman::parse_removal_print(text) else {
        return;
    };
    // Writing the accepted lines back gives the input's lines: nothing is dropped, added or changed. Each name is a
    // package name and appears once.
    let again: Vec<String> = list
        .iter()
        .map(|line| format!("{} {}", line.name, line.version))
        .collect();
    assert!(again.iter().map(String::as_str).eq(text.lines()));
    for (index, line) in list.iter().enumerate() {
        assert!(tidewise_names::is_valid_package_name(&line.name));
        assert!(list.iter().take(index).all(|other| other.name != line.name));
    }
});
