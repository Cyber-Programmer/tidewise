#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_journal::parse_header;

// What `journalctl --header` printed. No panic; accepted times come from the two lines and are in order.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Ok(header) = parse_header(&text) {
        assert!(header.head_us > 0 && header.head_us <= header.tail_us);
        assert!(
            text.lines()
                .any(|line| line.starts_with("Head realtime timestamp: "))
        );
        assert!(
            text.lines()
                .any(|line| line.starts_with("Tail realtime timestamp: "))
        );
    }
});
