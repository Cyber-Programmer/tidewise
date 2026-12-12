#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_helper_protocol::{
    Action, Details, MAX_DETAILS_BYTES, MAX_REMOVE_TARGETS, MAX_REMOVE_TRANSACTION,
    MAX_SUMMARY_BYTES, Request, event_line, parse_event, parse_request, request_json, summary,
    validate,
};

fn assert_summary_is_safe(request: &Request) {
    let text = summary(request);
    assert!(text.len() <= MAX_SUMMARY_BYTES, "summary too long");
    assert!(
        text.bytes().all(|b| (0x20..=0x7e).contains(&b)),
        "summary is not printable ASCII"
    );
}

/// A summary of a request that passed validation is what the genuine password dialog shows (threat T-02, question 21):
/// the dialog draws markup and links and grows with the text, so it may hold only name characters (letters, digits and
/// `@ . _ + -`, the package-name allow-list) and the separators summary.rs writes (space, `/`, `(`, `)`), and must stay
/// within the cap. Spelled out here because the fuzz crate does not depend on `tidewise-names`; the unit test in
/// `crates/helper-protocol/tests/hostile_input.rs` derives the same set from the allow-list, so a drift between the two
/// shows as a failure of one of them.
fn assert_summary_is_safe_for_the_dialog(request: &Request) {
    let text = summary(request);
    assert!(text.len() <= MAX_SUMMARY_BYTES, "summary too long");
    assert!(
        text.chars()
            .all(|c| c.is_ascii_alphanumeric() || " /().@_+-".contains(c)),
        "an accepted request has a summary with a character the dialog could interpret: {text:?}"
    );
}

/// What the helper relies on in an accepted removal (decision 0021): names go to pacman after "--", but none may look
/// like an option, every target is on the confirmed list, and the lists are bounded.
fn assert_an_accepted_removal_is_bounded(request: &Request) {
    let Action::Remove(remove) = &request.action else {
        return;
    };
    assert!((1..=MAX_REMOVE_TARGETS).contains(&remove.targets.len()));
    assert!((1..=MAX_REMOVE_TRANSACTION).contains(&remove.transaction.len()));
    for name in &remove.targets {
        assert!(!name.starts_with('-') && !name.contains('/'), "{name:?}");
        assert!(
            remove.transaction.iter().any(|line| &line.name == name),
            "a target that is not on the list: {name:?}"
        );
    }
}

// Everything the helper reads (a request on stdin) and everything the app reads (an event line) goes through
// a parser of outside data. Ok and Err are both fine; a panic, a hang, or a broken promise below is a bug.
fuzz_target!(|data: &[u8]| {
    // 1. The one door. Whatever it accepts must pass the allow-list again and have a safe summary.
    if let Ok(request) = parse_request(data) {
        assert_eq!(validate(&request), Ok(()), "accepted but not valid");
        assert_summary_is_safe(&request);
        assert_summary_is_safe_for_the_dialog(&request);
        assert_an_accepted_removal_is_bounded(&request);
        // What the app would write for it is read back as the same request (6.4b).
        if let Ok(written) = request_json(&request) {
            assert_eq!(parse_request(&written), Ok(request), "did not round-trip");
        }
    }

    // 2. Whatever serde alone accepts (before validation) must still give a safe summary: summary() is total.
    if let Ok(request) = serde_json::from_slice::<Request>(data) {
        assert_summary_is_safe(&request);
    }

    // 3. Helper output as the app reads it: a parsed event prints back as one line that parses to the same
    //    event, and its text is clean and capped.
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(event) = parse_event(text) {
            let line = event_line(&event);
            assert!(!line.contains('\n'), "event line has a new line");
            assert_eq!(parse_event(&line), Ok(event), "event did not round-trip");
        }
        let details = Details::from_raw(text);
        assert!(details.as_str().len() <= MAX_DETAILS_BYTES);
        assert!(
            details
                .as_str()
                .chars()
                .all(|c| !c.is_control() || c == '\n')
        );
    }
});
