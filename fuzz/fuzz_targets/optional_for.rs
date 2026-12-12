#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_names::is_valid_package_name;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(records) = tidewise_pacman::parse_optional_for(text) else {
        return;
    };
    for (name, users) in records {
        assert!(is_valid_package_name(&name));
        assert!(users.iter().all(|user| is_valid_package_name(user)));
    }
});
