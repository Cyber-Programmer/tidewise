#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // The input is `pacman-conf HoldPkg` output and a name to match, split at the first NUL byte.
    let (config, name) = text.split_once('\0').unwrap_or((text, ""));
    let Ok(patterns) = tidewise_pacman::parse_hold_pkg(config) else {
        return;
    };
    assert_eq!(patterns.len(), config.lines().count());
    for (pattern, line) in patterns.iter().zip(config.lines()) {
        let matched = pattern.matches(name);
        // A line with no special character matches itself and nothing else.
        if !line.contains(['*', '?', '[', '\\']) {
            assert_eq!(matched, line == name);
        }
        // `*` in front only ever matches more.
        if let Ok(wider) = tidewise_names::HoldPattern::parse(&format!("*{line}")) {
            assert!(!matched || wider.matches(name));
        }
    }
});
