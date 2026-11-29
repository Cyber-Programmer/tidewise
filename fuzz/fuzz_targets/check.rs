#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_names::{is_helper_repo_name, is_valid_package_name, is_version_text};
use tidewise_pacman::{Listed, parse_check};

// pacman's download-only check (WBS 6.20): outside data that decides whether the root helper goes on. The input is
// stdout and stderr in one, split at the first NUL byte. Ok and Err are both fine; a panic, a hang, or a broken promise
// below is a bug.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (stdout, stderr) = text.split_once('\0').unwrap_or((text, ""));
    let Ok(check) = parse_check(stdout, stderr) else {
        return;
    };
    // Accepted output ended at the download question, and holds no control character but the new line.
    assert!(stderr.ends_with(":: Proceed with download? [Y/n] "));
    assert!(
        !stdout
            .chars()
            .chain(stderr.chars())
            .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "a control character was let through"
    );
    match &check.packages {
        Listed::Rows(rows) => {
            for row in rows {
                assert!(is_helper_repo_name(&row.repo));
                assert!(is_valid_package_name(&row.name));
                assert!(is_version_text(&row.version));
            }
        }
        Listed::Words(words) => assert!(words.iter().all(|w| !w.is_empty() && !w.contains(' '))),
    }
    for question in &check.questions {
        assert!(!question.dependency.is_empty());
        assert!(!question.candidates.is_empty());
        for candidate in &question.candidates {
            assert!(is_helper_repo_name(&candidate.repo));
            assert!(is_valid_package_name(&candidate.name));
        }
    }
    // Fail closed: one unknown line, wherever it is added at the end of a stream, refuses everything.
    assert!(parse_check(&format!("{stdout}\nzzz unknown\n"), stderr).is_err());
    assert!(parse_check(stdout, &format!("zzz unknown\n{stderr}")).is_err());
});
