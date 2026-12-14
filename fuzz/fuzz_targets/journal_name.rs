#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_journal::parse_journal_name;

// A file name in a journal folder. No panic; an accepted name holds nothing that could be a path or a pattern (it is
// handed to `journalctl --file`, which takes patterns).
fuzz_target!(|data: &[u8]| {
    let name = String::from_utf8_lossy(data);
    if parse_journal_name(&name).is_some() {
        assert!(name.ends_with(".journal") || name.ends_with(".journal~"));
        assert!(
            name.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"@-.~".contains(&byte))
        );
    }
});
