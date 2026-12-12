#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_names::is_valid_package_name;
use tidewise_pacman::Refusal;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // The input is stdout and stderr in one: they are split at the first NUL byte.
    let (stdout, stderr) = text.split_once('\0').unwrap_or((text, ""));
    let Some(refusal) = tidewise_pacman::parse_removal_refusal(stdout, stderr) else {
        return;
    };
    // A recognised refusal holds at least one item, and its names are package names: the card shows them.
    match refusal {
        Refusal::Needed(needs) => {
            assert!(!needs.is_empty());
            for need in needs {
                assert!(is_valid_package_name(&need.target));
                assert!(is_valid_package_name(&need.required_by));
                assert!(!need.dependency.is_empty());
                assert!(!need.dependency.chars().any(char::is_control));
            }
        }
        Refusal::NotFound(names) => {
            assert!(!names.is_empty());
            assert!(names.iter().all(|name| is_valid_package_name(name)));
        }
        Refusal::Held => assert!(stdout.contains("HoldPkg was found in target list")),
    }
});
