//! Which kind of failure a failed pacman run was, from the words pacman printed on stderr (WBS 6.7a).
//!
//! One pure function, `judge_failure`, like `judge_check`. It is built on real pacman output measured in the test
//! container (`tests/fixtures/pacman-failure/`, `tests/fixtures/pacman/container/download-*`), and it is **fail safe**:
//! anything it is not sure of is `Other`, which keeps the generic card.
//!
//! What was measured, and so how it decides: the closing line of pacman (`error: failed to commit transaction (…)`)
//! does not tell the cause by itself (a damaged file, an unknown key and a key nobody trusts all end with the same
//! line; a refused connection and a full disk both end with `failed to retrieve some files`). The lines before it
//! decide the kind; the closing line says at which stage pacman stopped, and must agree with the kind.
//!
//! This module reads text and changes nothing. It is not the helper's judgement: the helper only passes pacman's words
//! on (`PacmanFailed`), and the app words the result.

/// What went wrong, in the terms a card can word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// There was no room: pacman's own space check, or a write that found the disk full while downloading.
    DiskFull,
    /// A write failed while a package was unpacked. pacman registers the package it stopped on, so files may be missing
    /// from something that looks installed.
    WriteFailed,
    /// A file the package wants is already there, owned by another package or by nobody.
    FileConflict,
    /// A signature pacman could not trust or verify because the keyring lacks the key or does not trust it: unknown
    /// trust, marginal trust, a key that is not there.
    KeyringOutdated,
    /// The package pacman downloaded does not match its signature or its checksum.
    DamagedDownload,
    /// The download failed: no connection, a mirror that is down or too slow.
    Download,
    /// Anything else, and anything the judge is not sure of.
    Other,
}

/// The judgement on one failed run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    /// pacman's own closing line says it stopped before it touched any package (the download, the integrity check, the
    /// space check and the file check come first). Never true for `WriteFailed` or `Other`, and never true when the
    /// closing line is missing (cut off): then the caller's counts decide.
    pub before_changes: bool,
    /// The failure came from refreshing the package lists (`failed to synchronize all databases`), so no package and,
    /// for Tidewise's private refresh, no real list was changed.
    pub during_sync: bool,
}

/// Where pacman says it stopped, from its closing line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// `error: failed to commit transaction (…)`: the download, the checks and the unpacking.
    Commit,
    /// `error: failed to prepare transaction (…)`: resolving dependencies. Nothing measured stops here for the kinds
    /// above, so no kind is compatible with it.
    Prepare,
    /// `error: failed to synchronize all databases (…)`: refreshing the package lists.
    Sync,
}

/// The last closing line of pacman: its stage and the reason in the outer brackets.
fn closing(stderr: &str) -> Option<(Stage, &str)> {
    stderr.lines().rev().find_map(|line| {
        for (prefix, stage) in [
            ("error: failed to commit transaction (", Stage::Commit),
            ("error: failed to prepare transaction (", Stage::Prepare),
            ("error: failed to synchronize all databases (", Stage::Sync),
        ] {
            let reason = line.strip_prefix(prefix).and_then(|r| r.strip_suffix(')'));
            if let Some(reason) = reason.filter(|reason| !reason.is_empty()) {
                return Some((stage, reason));
            }
        }
        None
    })
}

/// What one line says about the cause, if it is one of the lines that were measured. A signature line with a reason
/// that was not measured says `Other`, which makes the whole judgement `Other`.
fn kind_of_line(line: &str) -> Option<FailureKind> {
    use FailureKind::*;
    if line.starts_with("error: Partition ") && line.contains(" too full: ") {
        return Some(DiskFull);
    }
    if line == "error: not enough free disk space" {
        return Some(DiskFull);
    }
    if line.starts_with("error: failed retrieving file '") {
        // A full disk ends like a lost connection ("failed to retrieve some files"): only this line tells them apart.
        return Some(if line.contains("Failure writing output to destination") {
            DiskFull
        } else {
            Download
        });
    }
    if line.contains(" exists in filesystem") || line.contains(" exists in both '") {
        return Some(FileConflict);
    }
    if line.contains(": signature from \"") {
        return Some(match line.rsplit_once("\" is ").map(|(_, reason)| reason) {
            Some("unknown trust" | "marginal trust") => KeyringOutdated,
            Some("invalid") => DamagedDownload,
            _ => Other,
        });
    }
    if line == "error: required key missing from keyring" {
        return Some(KeyringOutdated);
    }
    if line.starts_with("error: could not extract ") && line.ends_with(" (Write failed)") {
        return Some(WriteFailed);
    }
    None
}

/// The one kind all the deciding lines agree on. `None` if there are none; `Other` if they disagree or one is unsure.
fn kind_of_lines(stderr: &str) -> Option<FailureKind> {
    let mut found: Option<FailureKind> = None;
    for kind in stderr.lines().filter_map(kind_of_line) {
        match found {
            None => found = Some(kind),
            Some(earlier) if earlier == kind => {}
            Some(_) => return Some(FailureKind::Other),
        }
    }
    found
}

/// Whether pacman's closing line is one this kind can end with, and so whether it stopped before any package changed.
fn fits(kind: FailureKind, stage: Stage, reason: &str) -> bool {
    use FailureKind::*;
    match (stage, kind) {
        (Stage::Prepare, _) => false,
        (Stage::Sync, Download | DiskFull) => {
            matches!(
                reason,
                "failed to retrieve some files" | "download library error"
            )
        }
        (Stage::Sync, _) => false,
        (Stage::Commit, DiskFull) => matches!(
            reason,
            "not enough free disk space"
                | "failed to retrieve some files"
                | "download library error"
        ),
        (Stage::Commit, FileConflict) => reason == "conflicting files",
        (Stage::Commit, KeyringOutdated) => matches!(
            reason,
            "invalid or corrupted package (PGP signature)" | "unexpected error"
        ),
        (Stage::Commit, DamagedDownload) => matches!(
            reason,
            "invalid or corrupted package (PGP signature)"
                | "invalid or corrupted package (checksum)"
        ),
        (Stage::Commit, WriteFailed) => reason == "transaction aborted",
        (Stage::Commit, Download) => {
            matches!(
                reason,
                "failed to retrieve some files" | "download library error"
            )
        }
        (_, Other) => false,
    }
}

/// The kind a closing line names on its own, for when the lines before it are missing.
fn kind_of_closing(stage: Stage, reason: &str) -> Option<FailureKind> {
    use FailureKind::*;
    match (stage, reason) {
        (Stage::Commit, "not enough free disk space") => Some(DiskFull),
        (Stage::Commit, "conflicting files") => Some(FileConflict),
        (Stage::Commit, "invalid or corrupted package (checksum)") => Some(DamagedDownload),
        (
            Stage::Commit | Stage::Sync,
            "failed to retrieve some files" | "download library error",
        ) => Some(Download),
        // "invalid or corrupted package (PGP signature)", "unexpected error" and "transaction aborted" cover several
        // causes, and a failure to prepare is not any of these.
        _ => None,
    }
}

/// The kind of failure in what a failed pacman run printed on stderr.
pub fn judge_failure(stderr: &str) -> Failure {
    let other = Failure {
        kind: FailureKind::Other,
        before_changes: false,
        during_sync: false,
    };
    let closing = closing(stderr);
    let kind = match (kind_of_lines(stderr), closing) {
        // The lines before the closing line say the cause; the closing line must be one that cause can end with.
        (Some(FailureKind::Other), _) => return other,
        (Some(kind), Some((stage, reason))) => {
            if !fits(kind, stage, reason) {
                return other;
            }
            kind
        }
        // The closing line was cut off: the lines decide, and no stage is claimed.
        (Some(kind), None) => {
            return Failure {
                kind,
                before_changes: false,
                during_sync: false,
            };
        }
        (None, Some((stage, reason))) => match kind_of_closing(stage, reason) {
            Some(kind) => kind,
            None => return other,
        },
        (None, None) => return other,
    };
    Failure {
        kind,
        before_changes: kind != FailureKind::WriteFailed,
        during_sync: matches!(closing, Some((Stage::Sync, _))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Measured on 2 Dec 2026 (pacman 7.1.0), the helper's real run. The `Details` of the helper's final line are exactly
    // this text.
    const DISK_BEFORE: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-before.real.stderr");
    const DISK_DOWNLOAD_CHECKED: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-download-checked.real.stderr");
    const DISK_DOWNLOAD_UNCHECKED: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-download-unchecked.real.stderr");
    const DISK_AFTER: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-after.real.stderr");
    const CONFLICT_UNOWNED: &str =
        include_str!("../../../tests/fixtures/pacman-failure/conflict-unowned.real.stderr");
    const CONFLICT_OWNED: &str =
        include_str!("../../../tests/fixtures/pacman-failure/conflict-owned.real.stderr");
    const CONFLICT_TWO_NEW: &str =
        include_str!("../../../tests/fixtures/pacman-failure/conflict-two-new.real.stderr");
    const UPDATE_CONFLICT: &str =
        include_str!("../../../tests/fixtures/pacman-failure/update-conflict-owned.real.stderr");
    const KEY_MISSING: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-unknown-key.real.stderr");
    const UNKNOWN_TRUST: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-unknown-trust.real.stderr");
    const MARGINAL_TRUST: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-marginal.real.stderr");
    const SIGNATURE_INVALID: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-damaged.real.stderr");
    const CHECKSUM: &str =
        include_str!("../../../tests/fixtures/pacman-failure/checksum-damaged.real.stderr");
    const NETWORK: &str =
        include_str!("../../../tests/fixtures/pacman-failure/network-refused.real.stderr");

    // The 6.5 downloads (an unreachable, a stalled and a missing mirror), the install/update run and the list refresh.
    const DOWNLOADS: [&str; 6] = [
        include_str!("../../../tests/fixtures/pacman/container/download-su-unresolvable.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-su-refused.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-su-stalled.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-su-404.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-sy-unresolvable.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-sy-stalled.stderr"),
    ];

    fn failure(kind: FailureKind, before_changes: bool, during_sync: bool) -> Failure {
        Failure {
            kind,
            before_changes,
            during_sync,
        }
    }

    #[test]
    fn every_measured_failure_is_told_apart() {
        use FailureKind::*;
        for (name, text, kind, before) in [
            ("disk before", DISK_BEFORE, DiskFull, true),
            (
                "disk, download, checked",
                DISK_DOWNLOAD_CHECKED,
                DiskFull,
                true,
            ),
            // The same closing line as a network failure: the file line says the disk was full.
            (
                "disk, download, unchecked",
                DISK_DOWNLOAD_UNCHECKED,
                DiskFull,
                true,
            ),
            // Part way through unpacking: pacman registered the package it failed on.
            ("disk after changes", DISK_AFTER, WriteFailed, false),
            ("unowned file", CONFLICT_UNOWNED, FileConflict, true),
            ("owned file", CONFLICT_OWNED, FileConflict, true),
            ("two new packages", CONFLICT_TWO_NEW, FileConflict, true),
            ("update", UPDATE_CONFLICT, FileConflict, true),
            ("key missing", KEY_MISSING, KeyringOutdated, true),
            ("unknown trust", UNKNOWN_TRUST, KeyringOutdated, true),
            ("marginal trust", MARGINAL_TRUST, KeyringOutdated, true),
            (
                "invalid signature",
                SIGNATURE_INVALID,
                DamagedDownload,
                true,
            ),
            ("checksum", CHECKSUM, DamagedDownload, true),
            ("network", NETWORK, Download, true),
        ] {
            assert_eq!(judge_failure(text), failure(kind, before, false), "{name}");
        }
    }

    #[test]
    fn every_download_of_the_6_5_fixtures_is_a_download_and_a_failed_refresh_says_so() {
        for (index, text) in DOWNLOADS.iter().enumerate() {
            // The last two are a refresh of the package lists, which changes no package.
            let refresh = index >= 4;
            assert_eq!(
                judge_failure(text),
                failure(FailureKind::Download, true, refresh),
                "{index}"
            );
        }
        assert_eq!(
            judge_failure("error: failed to commit transaction (download library error)"),
            failure(FailureKind::Download, true, false)
        );
    }

    /// The helper keeps only the first 4 KiB, so the closing line of a long error can be missing: the lines before it
    /// decide, and "before any change" is not claimed.
    #[test]
    fn a_cut_off_error_is_judged_by_its_lines_and_claims_no_stage() {
        use FailureKind::*;
        let retrieving =
            "error: failed retrieving file 'a.pkg.tar.zst' from m : Could not resolve host: m\n";
        let writing = "error: failed retrieving file 'a.pkg.tar.zst' from m : Failure writing output to destination, passed 1 returned 4\n";
        for (text, kind) in [
            (retrieving.repeat(200), Download),
            (writing.repeat(200), DiskFull),
            (
                "error: Partition /opt/x too full: 257 blocks needed, 16 blocks free\n".to_string(),
                DiskFull,
            ),
            (
                "tidewise-fail-file: /usr/share/f exists in filesystem\n".repeat(100),
                FileConflict,
            ),
            (
                "error: p: signature from \"A <a@b>\" is unknown trust\n".repeat(50),
                KeyringOutdated,
            ),
            (
                "error: p: signature from \"A <a@b>\" is invalid\n".repeat(50),
                DamagedDownload,
            ),
            (
                "error: could not extract /opt/x (Write failed)\n".to_string(),
                WriteFailed,
            ),
        ] {
            assert_eq!(
                judge_failure(&text),
                failure(kind, false, false),
                "{}",
                &text[..text.len().min(60)]
            );
        }
    }

    /// The closing line alone is enough where the lines before it are missing but it names one cause.
    #[test]
    fn a_closing_line_alone_is_enough_where_it_names_one_cause() {
        use FailureKind::*;
        for (text, kind) in [
            (
                "error: failed to commit transaction (not enough free disk space)",
                DiskFull,
            ),
            (
                "error: failed to commit transaction (conflicting files)",
                FileConflict,
            ),
            (
                "error: failed to commit transaction (invalid or corrupted package (checksum))",
                DamagedDownload,
            ),
            (
                "error: failed to commit transaction (failed to retrieve some files)",
                Download,
            ),
        ] {
            assert_eq!(judge_failure(text), failure(kind, true, false), "{text}");
        }
        // These closing lines cover several causes: only the lines before them can say which.
        for text in [
            "error: failed to commit transaction (invalid or corrupted package (PGP signature))",
            "error: failed to commit transaction (unexpected error)",
            "error: failed to commit transaction (transaction aborted)",
        ] {
            assert_eq!(judge_failure(text).kind, FailureKind::Other, "{text}");
        }
    }

    #[test]
    fn anything_it_is_not_sure_of_is_other() {
        let other = failure(FailureKind::Other, false, false);
        for text in [
            "",
            "   \n",
            "error: x",
            "error: failed to prepare transaction (conflicting dependencies)",
            "error: unresolvable package conflicts detected\nerror: failed to prepare transaction (conflicting dependencies)",
            // A mirror failed, another one worked, and the install then broke for its own reason.
            "error: failed retrieving file 'a' from m : Operation too slow\n\
             error: failed to commit transaction (conflicting files)",
            // A closing line that does not fit the lines before it.
            "error: Partition /x too full: 2 blocks needed, 1 blocks free\n\
             error: failed to commit transaction (conflicting files)",
            // Two causes at once.
            "error: p: signature from \"A\" is unknown trust\nerror: q: signature from \"A\" is invalid\n\
             error: failed to commit transaction (invalid or corrupted package (PGP signature))",
            // A signature problem the judge has not measured (an expired key).
            "error: p: signature from \"A\" is expired\n\
             error: failed to commit transaction (invalid or corrupted package (PGP signature))",
            "error: p: signature from \"A\" is unknown trust\nerror: p: signature from \"B\" is expired",
            // "transaction aborted" says nothing by itself.
            "error: failed to commit transaction (transaction aborted)",
            "warning: directory permissions differ on /x\nerror: failed to commit transaction (transaction aborted)",
        ] {
            assert_eq!(judge_failure(text), other, "{text}");
        }
    }

    #[test]
    fn before_changes_is_only_said_when_pacmans_own_closing_line_says_so() {
        for text in [
            DISK_AFTER,
            "error: could not extract /opt/x (Write failed)\n",
            "error: p: signature from \"A\" is invalid\n",
            "error: Partition /x too full: 2 blocks needed, 1 blocks free\n",
            "",
        ] {
            assert!(!judge_failure(text).before_changes, "{text}");
        }
    }

    #[test]
    fn a_hostile_text_is_judged_without_surprises() {
        let long = "error: ".repeat(10_000);
        let many_closings =
            "error: failed to commit transaction (conflicting files)\n".repeat(1000);
        for text in [
            long.as_str(),
            "\u{0}\u{1b}[31merror\u{1b}[0m: failed to commit transaction (conflicting files)",
            "error: failed to commit transaction (conflicting files",
            "error: failed to commit transaction ()",
            "error: failed to commit transaction (((((",
            "  error: failed to commit transaction (conflicting files)  ",
            "ERROR: FAILED TO COMMIT TRANSACTION (CONFLICTING FILES)",
        ] {
            // Only a clean closing line counts: nothing else may claim a stage.
            let judged = judge_failure(text);
            assert!(
                !judged.before_changes || judged.kind != FailureKind::Other,
                "{text}"
            );
        }
        assert_eq!(
            judge_failure(&many_closings),
            failure(FailureKind::FileConflict, true, false)
        );
    }
}
