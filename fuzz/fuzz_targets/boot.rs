#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_core::proc_stat::parse_boot_time;

// The app reads `/proc/stat` for the boot time (WBS 6.22). Whatever it holds: no panic, and a time is given only when
// the text has exactly one `btime` line, written as `btime <ASCII digits>` and ended by its newline.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let lines: Vec<&str> = text
        .split_inclusive('\n')
        .filter(|line| line.split_ascii_whitespace().next() == Some("btime"))
        .collect();
    match parse_boot_time(&text) {
        None => {}
        Some(time) => {
            assert_eq!(lines.len(), 1);
            let line = lines.first().copied().unwrap_or_default();
            let digits = line
                .strip_prefix("btime ")
                .and_then(|rest| rest.strip_suffix('\n'));
            assert!(digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())));
            assert_eq!(digits.and_then(|d| d.parse::<u64>().ok()), Some(time));
        }
    }
});
