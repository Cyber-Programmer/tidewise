#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::{FailureKind, judge_failure};

// What a failed pacman run printed on stderr (WBS 6.7a): outside data that decides which card the app shows. Every
// answer is fine; a panic, a hang, or a broken promise below is a bug.
const WORDS: [&str; 9] = [
    "too full",
    "not enough free disk space",
    "failed retrieving file '",
    "exists in filesystem",
    "exists in both '",
    "signature from \"",
    "required key missing from keyring",
    " (Write failed)",
    "failed to ",
];

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let failure = judge_failure(text);

    // Fail safe: a kind needs one of the measured words, and a stage needs pacman's closing line.
    if failure.kind != FailureKind::Other {
        assert!(WORDS.iter().any(|word| text.contains(word)), "{text:?}");
    }
    if failure.before_changes || failure.during_sync {
        assert!(
            text.contains("failed to commit transaction (")
                || text.contains("failed to synchronize all databases ("),
            "{text:?}"
        );
    }
    // Never claimed for what pacman may have half done, or for what is not understood.
    if matches!(failure.kind, FailureKind::Other | FailureKind::WriteFailed) {
        assert!(!failure.before_changes && !failure.during_sync);
    }
    // A refresh of the lists changes no package, and only a download or a full disk ends it.
    if failure.during_sync {
        assert!(failure.before_changes);
        assert!(matches!(
            failure.kind,
            FailureKind::Download | FailureKind::DiskFull
        ));
    }
    // A harmless line in front changes nothing: the closing line is the last one and the deciding lines are the same.
    assert_eq!(
        judge_failure(&format!("warning: harmless\n{text}")),
        failure
    );
});
