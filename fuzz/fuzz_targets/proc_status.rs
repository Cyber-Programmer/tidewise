#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_core::proc_status::parse_uids;

// The `Uid:` line of `/proc/<pid>/status`. No panic; an answer comes from a `Uid:` line holding those two numbers
// first, and a process is "mine" only when both are.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Some(uids) = parse_uids(&text) {
        assert!(text.lines().any(|line| {
            let mut words = line
                .strip_prefix("Uid:")
                .unwrap_or("")
                .split_ascii_whitespace();
            words.next().and_then(|w| w.parse().ok()) == Some(uids.real)
                && words.next().and_then(|w| w.parse().ok()) == Some(uids.effective)
        }));
        assert_eq!(uids.are_only(uids.real), uids.real == uids.effective);
    }
});
