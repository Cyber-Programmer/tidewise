//! What a clean of the package cache says about names and folders (review 8.1 R-07 and R-08), and a journal trim about
//! names. Both are outside data to the app: it shows them, so each is checked when a line or a status file is read.

use serde::{Deserialize, Serialize};
use tidewise_names::parse_cache_name;

use crate::validate::is_archived_journal_name;
use crate::{Action, MAX_CLEAN_FILES, MAX_JOURNAL_FILES};

/// Most names on one event line, so that a line stays under `MAX_EVENT_LINE_BYTES`.
pub const MAX_REMOVED_NAMES_PER_LINE: usize = 50;
/// Most skipped folders: as many as are taken from `pacman-conf CacheDir`.
pub const MAX_SKIPPED_FOLDERS: usize = 16;
/// Longest folder path, in bytes.
pub const MAX_FOLDER_PATH_BYTES: usize = 4096;

/// Names of files that were removed: by a clean a package file, or a signature whose package file was already gone; by a
/// journal trim an archived journal file. Never in the system journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemovedFiles {
    pub names: Vec<String>,
}

/// A cache folder a clean left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedFolder {
    /// As `pacman-conf CacheDir` prints it.
    pub path: String,
    pub reason: FolderProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderProblem {
    /// The folder, or a folder above it, is a link.
    Linked,
    /// Not a folder, cannot be read, not owned by root, or others can write to it.
    Unusable,
    /// It holds a package repository's database, so its files are a repository's too.
    HoldsRepository,
}

/// Whether one line's names are ones a helper can have sent: all cache file names or all archived journal files, at
/// most `MAX_REMOVED_NAMES_PER_LINE`.
pub(crate) fn line_is_valid(names: &[String]) -> bool {
    names.len() <= MAX_REMOVED_NAMES_PER_LINE
        && (names.iter().all(|name| is_cache_name(name))
            || names.iter().all(|name| is_archived_journal_name(name)))
}

/// Whether a status file's names are ones its action can have removed, and no more than a request of it can name.
pub(crate) fn names_fit_action(action: &Action, names: &[String]) -> bool {
    match action {
        Action::TrimJournal(_) => {
            names.len() <= MAX_JOURNAL_FILES
                && names.iter().all(|name| is_archived_journal_name(name))
        }
        _ => names.len() <= MAX_CLEAN_FILES && names.iter().all(|name| is_cache_name(name)),
    }
}

fn is_cache_name(name: &str) -> bool {
    parse_cache_name(name).is_ok()
}

impl SkippedFolder {
    /// An absolute path without control characters, of a length `pacman-conf` output is read with.
    pub(crate) fn is_valid(&self) -> bool {
        self.path.starts_with('/')
            && self.path.len() <= MAX_FOLDER_PATH_BYTES
            && !self.path.chars().any(char::is_control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CleanPackageCache, Event, EventError, JobStatus, MAX_EVENT_LINE_BYTES, MAX_STATUS_BYTES,
        MAX_STATUS_NOTICES, Notice, Outcome, STATUS_FORMAT, StatusError, event_line, parse_event,
        parse_status, status_json,
    };

    const NAME: &str = "a-1:1.0-1-any.pkg.tar.zst";

    fn removed(names: &[&str]) -> Event {
        Event::RemovedFiles(RemovedFiles {
            names: names.iter().map(ToString::to_string).collect(),
        })
    }

    fn skipped(path: &str, reason: FolderProblem) -> Event {
        Event::FolderSkipped(SkippedFolder {
            path: path.to_string(),
            reason,
        })
    }

    /// A name of the longest length a file name can have.
    fn long_name(n: usize) -> String {
        let ending = "-1-1-any.pkg.tar.zst.sig";
        format!("{}{n:05}{ending}", "a".repeat(255 - 5 - ending.len()))
    }

    #[test]
    fn the_two_events_are_one_line_each_and_read_back() {
        let sig = format!("{NAME}.sig");
        for (event, line) in [
            (
                removed(&[NAME, &sig]),
                format!(r#"{{"removed_files":{{"names":["{NAME}","{sig}"]}}}}"#),
            ),
            (
                skipped("/srv/my cache/", FolderProblem::Linked),
                r#"{"folder_skipped":{"path":"/srv/my cache/","reason":"linked"}}"#.to_string(),
            ),
            (
                skipped("/srv/c", FolderProblem::Unusable),
                r#"{"folder_skipped":{"path":"/srv/c","reason":"unusable"}}"#.to_string(),
            ),
        ] {
            assert_eq!(event_line(&event), line);
            assert_eq!(parse_event(&line), Ok(event));
        }
    }

    #[test]
    fn a_line_no_helper_can_have_sent_is_refused() {
        let too_many = vec![NAME; MAX_REMOVED_NAMES_PER_LINE + 1];
        for event in [
            removed(&[]),
            removed(&too_many),
            removed(&["../x-1-1-any.pkg.tar.zst"]),
            removed(&["notes.txt"]),
            removed(&[NAME, "a-1-1-any.pkg.tar.zst.part"]),
            skipped("relative", FolderProblem::Linked),
            skipped("", FolderProblem::Linked),
            skipped("/a\nb", FolderProblem::Linked),
            skipped(&format!("/{}", "a".repeat(4096)), FolderProblem::Linked),
        ] {
            let line = event_line(&event);
            assert_eq!(parse_event(&line), Err(EventError::Malformed), "{line}");
        }
        for line in [
            r#"{"removed_files":{"names":[],"more":1}}"#,
            r#"{"folder_skipped":{"path":"/a","reason":"full"}}"#,
            r#"{"folder_skipped":{"path":"/a","reason":"linked","more":1}}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn the_fullest_lines_fit_the_line_limit() {
        let names: Vec<String> = (0..MAX_REMOVED_NAMES_PER_LINE).map(long_name).collect();
        for event in [
            Event::RemovedFiles(RemovedFiles { names }),
            skipped(
                &format!("/{}", "\\".repeat(MAX_FOLDER_PATH_BYTES - 1)),
                FolderProblem::Unusable,
            ),
        ] {
            let line = event_line(&event);
            assert!(line.len() <= MAX_EVENT_LINE_BYTES, "{}", line.len());
            assert_eq!(parse_event(&line), Ok(event));
        }
    }

    fn status(removed_files: Vec<String>, skipped_folders: Vec<SkippedFolder>) -> JobStatus {
        JobStatus {
            format: STATUS_FORMAT,
            helper_pid: 1,
            caller_uid: Some(1000),
            started_at: 1,
            finished_at: Some(2),
            action: Action::CleanPackageCache(CleanPackageCache {
                keep: 3,
                old_versions: (0..MAX_CLEAN_FILES)
                    .map(|n| {
                        let ending = "-1-1-any.pkg.tar.zst";
                        format!("{}{n:05}{ending}", "a".repeat(255 - 5 - ending.len()))
                    })
                    .collect(),
                removed_apps: vec![],
            }),
            progress: None,
            step: None,
            activity: None,
            notices: vec![Notice::AuditEntryNotWritten; MAX_STATUS_NOTICES],
            lines: vec![],
            outcome: Some(Outcome::Ok),
            freed: None,
            removed_files,
            skipped_folders,
        }
    }

    fn folder() -> SkippedFolder {
        SkippedFolder {
            path: format!("/{}", "\\".repeat(MAX_FOLDER_PATH_BYTES - 1)),
            reason: FolderProblem::Unusable,
        }
    }

    /// The request's names, every one of them removed and the most folders skipped: what `MAX_STATUS_BYTES` must hold.
    #[test]
    fn the_fullest_status_of_a_clean_fits_and_reads_back() {
        let full = status(
            (0..MAX_CLEAN_FILES).map(long_name).collect(),
            vec![folder(); MAX_SKIPPED_FOLDERS],
        );
        let bytes = status_json(&full);
        assert!(bytes.len() <= MAX_STATUS_BYTES, "{}", bytes.len());
        assert_eq!(parse_status(&bytes), Ok(full));
    }

    #[test]
    fn a_status_file_with_more_or_other_names_and_folders_is_refused() {
        let one = |name: &str| vec![name.to_string()];
        for bad in [
            status((0..=MAX_CLEAN_FILES).map(long_name).collect(), vec![]),
            status(one("../x-1-1-any.pkg.tar.zst"), vec![]),
            status(vec![], vec![folder(); MAX_SKIPPED_FOLDERS + 1]),
            status(
                vec![],
                vec![SkippedFolder {
                    path: "relative".to_string(),
                    reason: FolderProblem::Linked,
                }],
            ),
        ] {
            assert_eq!(parse_status(&status_json(&bad)), Err(StatusError::Invalid));
        }
    }

    /// A status file written before these two existed.
    #[test]
    fn a_status_file_without_them_has_none() {
        let mut value = serde_json::to_value(status(vec![], vec![])).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("removed_files");
        object.remove("skipped_folders");
        let read = parse_status(value.to_string().as_bytes()).unwrap();
        assert!(read.removed_files.is_empty() && read.skipped_folders.is_empty());
    }

    const JOURNAL_NAME: &str =
        "system@0123456789abcdef0123456789abcdef-0000000000000001-000660c361ae522b.journal";
    const TRIMMED: &str = include_str!("../../../tests/fixtures/helper-status/finished-trim.json");

    #[test]
    fn the_names_a_trim_removed_are_one_line_and_read_back() {
        let event = removed(&[JOURNAL_NAME]);
        assert_eq!(parse_event(&event_line(&event)), Ok(event));
        for name in [
            "system.journal",
            "system@1-2.journal~",
            "../system@0123456789abcdef0123456789abcdef-0000000000000001-000660c361ae522b.journal",
        ] {
            let line = event_line(&removed(&[name]));
            assert_eq!(parse_event(&line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn the_status_of_a_trim_reads_back_with_journal_names_only() {
        let read = parse_status(TRIMMED.as_bytes()).unwrap();
        assert!(matches!(read.action, Action::TrimJournal(_)));
        assert_eq!(read.removed_files, [JOURNAL_NAME]);
        assert_eq!(status_json(&read), TRIMMED.trim_end().as_bytes());

        // Each action's names are its own kind.
        let mut wrong = read.clone();
        wrong.removed_files = vec![NAME.to_string()];
        assert_eq!(
            parse_status(&status_json(&wrong)),
            Err(StatusError::Invalid)
        );
        let clean = status(vec![JOURNAL_NAME.to_string()], vec![]);
        assert_eq!(
            parse_status(&status_json(&clean)),
            Err(StatusError::Invalid)
        );
        let mut too_many = read;
        too_many.removed_files = vec![JOURNAL_NAME.to_string(); crate::MAX_JOURNAL_FILES + 1];
        assert_eq!(
            parse_status(&status_json(&too_many)),
            Err(StatusError::Invalid)
        );
    }
}
