//! `JobStatus`: what `/run/tidewise-job/status.json` holds (decision 0013). The root helper writes it, the app reads it.
//!
//! The app treats it like any other outside data: a size cap before parsing, unknown keys refused, the action
//! validated again, and every output line cleaned again (`OutputLine` does that on read).

use serde::{Deserialize, Serialize};

use crate::cache_result::names_are_valid;
use crate::{
    Action, Activity, Freed, Notice, Outcome, OutputLine, PROTOCOL_VERSION, Progress, Request,
    SkippedFolder, Step, validate,
};
use crate::{MAX_CLEAN_FILES, MAX_SKIPPED_FOLDERS};

/// The format this build writes (4: a job may be a clean of the package cache, with what it freed; 3: a removal, with
/// its notices and refusals; 2, decision 0019: a download reading may carry the total).
pub const STATUS_FORMAT: u32 = 4;
/// The oldest format this build still reads. Format 1 has no download total.
pub const MIN_STATUS_FORMAT: u32 = 1;
/// Biggest status file, in bytes. The writer cannot exceed it: the allow-list bounds the action at about 1.5 MB (5,000
/// lines of a name, repository and version at their longest), 300 lines add at most about 0.32 MB as JSON, and the rest
/// is small. A clean runs no pacman output into it: its action and its removed names are about 1.3 MB each.
pub const MAX_STATUS_BYTES: usize = 3 * 1024 * 1024;
/// Most output lines kept: as many as the app's details panel keeps.
pub const MAX_STATUS_LINES: usize = 300;
/// Most notices: the helper has nine kinds and sends each at most once.
pub const MAX_STATUS_NOTICES: usize = 9;

/// One job, running (`outcome` is `None`) or ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobStatus {
    pub format: u32,
    /// The process that holds the job lock while the job runs.
    pub helper_pid: u32,
    /// Who asked (`PKEXEC_UID`), if known.
    pub caller_uid: Option<u32>,
    /// Unix seconds.
    pub started_at: u64,
    /// Unix seconds; `None` while the job runs.
    pub finished_at: Option<u64>,
    /// What was asked for, with the confirmed list.
    pub action: Action,
    pub progress: Option<Progress>,
    pub step: Option<Step>,
    pub activity: Option<Activity>,
    pub notices: Vec<Notice>,
    /// The latest output lines, oldest first.
    pub lines: Vec<StatusLine>,
    pub outcome: Option<Outcome>,
    /// What a clean of the package cache removed (format 4).
    #[serde(default)]
    pub freed: Option<Freed>,
    /// The names a clean removed (format 4).
    #[serde(default)]
    pub removed_files: Vec<String>,
    /// The cache folders a clean left out (format 4).
    #[serde(default)]
    pub skipped_folders: Vec<SkippedFolder>,
}

/// One line of pacman's output and its number in the job (from 1), so a reader can tell new lines from seen ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusLine {
    pub number: u64,
    pub text: OutputLine,
}

/// Why a status file was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusError {
    TooLarge,
    Malformed,
    /// A format number this build does not read: a different Tidewise wrote it.
    Format,
    /// The action does not pass the request allow-list, or there are too many lines or notices.
    Invalid,
}

/// Reads one status file.
pub fn parse_status(bytes: &[u8]) -> Result<JobStatus, StatusError> {
    if bytes.len() > MAX_STATUS_BYTES {
        return Err(StatusError::TooLarge);
    }
    let status: JobStatus = match serde_json::from_slice(bytes) {
        Ok(status) => status,
        Err(_) => {
            return Err(match serde_json::from_slice::<FormatOnly>(bytes) {
                Ok(peek) if !is_known_format(peek.format) => StatusError::Format,
                _ => StatusError::Malformed,
            });
        }
    };
    if !is_known_format(status.format) {
        return Err(StatusError::Format);
    }
    let request = Request {
        protocol_version: PROTOCOL_VERSION,
        action: status.action.clone(),
    };
    if status.lines.len() > MAX_STATUS_LINES
        || status.notices.len() > MAX_STATUS_NOTICES
        || !names_are_valid(&status.removed_files, MAX_CLEAN_FILES)
        || status.skipped_folders.len() > MAX_SKIPPED_FOLDERS
        || !status.skipped_folders.iter().all(SkippedFolder::is_valid)
        || validate(&request).is_err()
    {
        return Err(StatusError::Invalid);
    }
    Ok(status)
}

/// The formats this build reads: its own and the one before.
fn is_known_format(format: u32) -> bool {
    (MIN_STATUS_FORMAT..=STATUS_FORMAT).contains(&format)
}

/// The bytes of a status file.
pub fn status_json(status: &JobStatus) -> Vec<u8> {
    // These types always serialize; an empty file (which the app cannot read) is the harmless fallback.
    serde_json::to_vec(status).unwrap_or_default()
}

/// Only the format number, read loosely, to tell "another Tidewise wrote it" from garbage.
#[derive(Deserialize)]
struct FormatOnly {
    format: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, ErrorKind, Notice, Phase};

    const RUNNING: &str = include_str!("../../../tests/fixtures/helper-status/running.json");
    const DONE: &str = include_str!("../../../tests/fixtures/helper-status/finished-ok.json");
    const FAILED: &str = include_str!("../../../tests/fixtures/helper-status/finished-error.json");
    const BROKEN: &str = include_str!("../../../tests/fixtures/helper-status/broken.json");

    fn parse(text: &str) -> Result<JobStatus, StatusError> {
        parse_status(text.as_bytes())
    }

    #[test]
    fn a_running_job_is_read() {
        let status = parse(RUNNING).unwrap();
        assert_eq!((status.helper_pid, status.caller_uid), (4321, Some(1000)));
        assert_eq!(
            (status.started_at, status.finished_at),
            (1_796_054_580, None)
        );
        assert_eq!(status.outcome, None);
        assert_eq!(status.progress.unwrap().phase, Phase::Installing);
        assert_eq!(status.lines.len(), 2);
        assert_eq!(status.lines[1].number, 2);
        assert_eq!(status.lines[1].text.as_str(), "upgrading zsh...");
        let Action::UpdateSystem(update) = status.action else {
            panic!("the fixture is an update");
        };
        assert_eq!(update.transaction.len(), 2);
    }

    #[test]
    fn finished_jobs_are_read_with_their_result() {
        let done = parse(DONE).unwrap();
        assert_eq!(done.outcome, Some(Outcome::Ok));
        assert!(done.finished_at.is_some());
        let failed = parse(FAILED).unwrap();
        assert_eq!(
            failed.outcome,
            Some(Outcome::Error(ErrorKind::DatabaseLocked))
        );
    }

    /// WBS 6.7a: the helper's own stop (and its one number) survives the status file, and an old `pacman_failed` result
    /// still reads: the old vocabulary is a subset of the new one, which is why `STATUS_FORMAT` stays 1.
    #[test]
    fn a_helper_stop_round_trips_in_a_status_file_and_an_old_result_still_reads() {
        const STOPPED: &str =
            include_str!("../../../tests/fixtures/helper-status/finished-helper-stopped.json");
        let stopped = parse(STOPPED).unwrap();
        assert_eq!(
            stopped.outcome,
            Some(Outcome::Error(ErrorKind::HelperStopped(
                crate::StopReason::SilentExit(3)
            )))
        );
        assert_eq!(parse_status(&status_json(&stopped)), Ok(stopped));
        let old = FAILED.replacen(
            "\"outcome\":{\"error\":\"database_locked\"}",
            "\"outcome\":{\"error\":{\"pacman_failed\":\"error: x\"}}",
            1,
        );
        assert!(matches!(
            parse(&old).unwrap().outcome,
            Some(Outcome::Error(ErrorKind::PacmanFailed(_)))
        ));
        // A status of an unknown reason is unusable, never half read.
        let unknown = STOPPED.replacen("silent_exit", "made_up", 1);
        assert_eq!(parse(&unknown), Err(StatusError::Malformed));
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        for text in [RUNNING, DONE, FAILED] {
            let status = parse(text).unwrap();
            let again = status_json(&status);
            assert_eq!(parse_status(&again), Ok(status));
        }
    }

    #[test]
    fn a_cut_or_broken_file_is_malformed() {
        assert_eq!(parse(BROKEN), Err(StatusError::Malformed));
        assert_eq!(parse(""), Err(StatusError::Malformed));
        assert_eq!(parse(&format!("{RUNNING}x")), Err(StatusError::Malformed));
    }

    #[test]
    fn an_unknown_key_is_refused_at_every_level() {
        for (from, to) in [
            ("\"format\":1", "\"format\":1,\"more\":1"),
            ("\"number\":1", "\"number\":1,\"more\":1"),
            ("\"transaction\":", "\"more\":1,\"transaction\":"),
        ] {
            let text = RUNNING.replacen(from, to, 1);
            assert_ne!(text, RUNNING, "{from}");
            assert_eq!(parse(&text), Err(StatusError::Malformed), "{to}");
        }
    }

    #[test]
    fn a_file_over_the_cap_is_refused_before_parsing() {
        let too_big = vec![b' '; MAX_STATUS_BYTES + 1];
        assert_eq!(parse_status(&too_big), Err(StatusError::TooLarge));
    }

    #[test]
    fn another_format_number_is_not_read_as_ours() {
        for number in [0, 5, 4_294_967_295u32] {
            let text = RUNNING.replacen("\"format\":1", &format!("\"format\":{number}"), 1);
            assert_eq!(parse(&text), Err(StatusError::Format), "{number}");
        }
    }

    /// Decision 0019: format 2 carries the download total inside the reading; format 1 files (an older helper's, or
    /// one that was running when Tidewise was updated) still read, with no total.
    #[test]
    fn formats_1_and_2_are_still_read_and_this_build_writes_4() {
        const V2: &str = include_str!("../../../tests/fixtures/helper-status/running-v2.json");
        assert_eq!(parse(RUNNING).map(|status| status.format), Ok(1));
        assert_eq!(parse(V2).map(|status| status.format), Ok(2));
        let status = parse(V2).unwrap();
        assert_eq!(
            status.activity,
            Some(Activity::Packages {
                bytes: 61_440,
                files_done: 0,
                current: Some(0),
                total: Some(140_086),
            })
        );
        assert_eq!(STATUS_FORMAT, 4, "what this build writes");
        // Written whole and read back.
        assert_eq!(parse_status(&status_json(&status)), Ok(status));
        // A format 1 file with a reading that has no total reads as no total.
        let old = RUNNING.replacen(
            "\"activity\":null",
            "\"activity\":{\"packages\":{\"bytes\":5,\"files_done\":0,\"current\":null}}",
            1,
        );
        assert_ne!(old, RUNNING);
        let old = parse(&old).unwrap();
        assert!(matches!(
            old.activity,
            Some(Activity::Packages { total: None, .. })
        ));
    }

    /// Format 3: a job may be a removal, and may carry the removal notices.
    #[test]
    fn a_removal_job_is_written_as_the_current_format_and_read_back() {
        let mut status = parse(RUNNING).unwrap();
        status.format = STATUS_FORMAT;
        status.action = Action::Remove(crate::Remove {
            targets: vec!["vim".to_string()],
            transaction: vec![crate::InstalledItem {
                name: "vim".to_string(),
                version: "9.1.1500-1".to_string(),
            }],
        });
        status.notices = vec![Notice::RemovalIncomplete(1), Notice::RemovalCheckSkipped];
        assert_eq!(parse_status(&status_json(&status)), Ok(status));
    }

    #[test]
    fn a_hostile_name_in_the_action_is_refused() {
        let text = RUNNING.replacen("\"name\":\"zsh\"", "\"name\":\"--root\"", 1);
        assert_ne!(text, RUNNING);
        assert_eq!(parse(&text), Err(StatusError::Invalid));
    }

    #[test]
    fn too_many_lines_or_notices_are_refused() {
        let mut status = parse(RUNNING).unwrap();
        let line = status.lines[0].clone();
        status.lines = vec![line; MAX_STATUS_LINES + 1];
        let bytes = serde_json::to_vec(&status).unwrap();
        assert_eq!(parse_status(&bytes), Err(StatusError::Invalid));

        let mut status = parse(RUNNING).unwrap();
        status.notices = vec![Notice::AuditEntryNotWritten; MAX_STATUS_NOTICES + 1];
        let bytes = serde_json::to_vec(&status).unwrap();
        assert_eq!(parse_status(&bytes), Err(StatusError::Invalid));
    }

    #[test]
    fn lines_are_cleaned_again_when_read() {
        let text = RUNNING.replacen("upgrading zsh...", "up\\u001b[31mgrading\\u202e zsh...", 1);
        assert_ne!(text, RUNNING);
        let status = parse(&text).unwrap();
        assert_eq!(status.lines[1].text.as_str(), "upgrading zsh...");
    }

    /// Format 4: a job may be a clean of the package cache, with what it removed.
    #[test]
    fn a_cache_clean_is_written_and_read_back_and_older_formats_have_nothing_freed() {
        assert_eq!(parse(RUNNING).unwrap().freed, None);
        let mut status = parse(RUNNING).unwrap();
        status.format = STATUS_FORMAT;
        status.action = Action::CleanPackageCache(crate::CleanPackageCache {
            keep: 2,
            old_versions: vec!["vim-9.1-1-x86_64.pkg.tar.zst".to_string()],
            removed_apps: vec![],
        });
        status.freed = Some(crate::Freed {
            files: 1,
            bytes: 4096,
            linked_files: 0,
        });
        status.notices = vec![Notice::CacheFilesAlreadyGone(1)];
        assert_eq!(parse_status(&status_json(&status)), Ok(status.clone()));
        // The action is validated again when the file is read.
        status.action = Action::CleanPackageCache(crate::CleanPackageCache {
            keep: 2,
            old_versions: vec!["../vim-9.1-1-x86_64.pkg.tar.zst".to_string()],
            removed_apps: vec![],
        });
        assert_eq!(
            parse_status(&status_json(&status)),
            Err(StatusError::Invalid)
        );
    }
}
