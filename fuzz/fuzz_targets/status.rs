#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_helper_protocol::{
    MAX_STATUS_LINES, MAX_STATUS_NOTICES, PROTOCOL_VERSION, Request, STATUS_FORMAT, parse_status,
    status_json, validate,
};

// The app reads `/run/tidewise-job/status.json` (decision 0013). Whatever it holds: no panic, and what is accepted is
// bounded, has an allow-listed action, and writes back to the same status.
fuzz_target!(|data: &[u8]| {
    let Ok(status) = parse_status(data) else {
        return;
    };
    // Format 1 (no download total) and the current one are read, nothing else (decision 0019).
    assert!((1..=STATUS_FORMAT).contains(&status.format));
    assert!(status.lines.len() <= MAX_STATUS_LINES);
    assert!(status.notices.len() <= MAX_STATUS_NOTICES);
    let request = Request {
        protocol_version: PROTOCOL_VERSION,
        action: status.action.clone(),
    };
    assert!(validate(&request).is_ok());
    assert!(
        status
            .lines
            .iter()
            .all(|line| !line.text.as_str().chars().any(char::is_control))
    );
    assert_eq!(parse_status(&status_json(&status)), Ok(status));
});
