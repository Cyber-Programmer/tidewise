#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_helper_protocol::{
    Activity, Details, Event, MAX_LISTS, MAX_OUTPUT_BYTES, OutputLine, event_line, parse_event,
};
use tidewise_names::is_helper_repo_name;

/// Anything that can move the cursor, hide text or reorder it (the ranges of the protocol's filter).
fn is_unwanted(c: char) -> bool {
    c.is_control()
        || matches!(
            u32::from(c),
            0xad | 0x600..=0x605
                | 0x61c
                | 0x6dd
                | 0x70f
                | 0x890..=0x891
                | 0x8e2
                | 0x180e
                | 0x200b..=0x200f
                | 0x2028..=0x202e
                | 0x2060..=0x206f
                | 0xfeff
                | 0xfff9..=0xfffb
                | 0x110bd
                | 0x110cd
                | 0x13430..=0x1343f
                | 0x1bca0..=0x1bca3
                | 0x1d173..=0x1d17a
                | 0xe0000..=0xe007f
        )
}

fn check_output(line: &OutputLine) {
    assert!(line.as_str().len() <= MAX_OUTPUT_BYTES);
    assert!(!line.as_str().chars().any(is_unwanted), "{line:?}");
    // Cleaning what is clean changes nothing.
    assert_eq!(&OutputLine::from_raw(line.as_str()), line);
}

// The app reads these lines from the helper's stdout (the app side of `read_events`), and the text of an output line
// is pacman's, so a package's install script chooses it. Whatever arrives: no panic, and what is accepted is clean,
// bounded and writes back to the same event. The same input is also cleaned as raw pacman text.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    check_output(&OutputLine::from_raw(text));
    assert!(
        !Details::from_raw(text)
            .as_str()
            .chars()
            .any(|c| c != '\n' && is_unwanted(c))
    );
    for line in text.split('\n') {
        let Ok(event) = parse_event(line) else {
            continue;
        };
        match &event {
            Event::Output(output) => check_output(output),
            Event::Activity(Activity::Lists(lists)) => {
                assert!(lists.len() <= MAX_LISTS);
                assert!(lists.iter().all(|l| is_helper_repo_name(l.repo.as_str())));
            }
            _ => {}
        }
        assert_eq!(parse_event(&event_line(&event)), Ok(event));
    }
});
