//! What the helper prints on stdout: one JSON object per line, progress and then a final result.
//!
//! Error kinds are codes with fixed plain-language texts. The only free text in any event is `Details` (pacman's
//! own words for a failed action), cleaned and capped, and the app shows it only under "Technical details"
//! (threat model T-15). Nothing here can carry a path the caller chose.

use crate::cache_result::line_is_valid;
use crate::{RemovedFiles, SkippedFolder};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use tidewise_names::is_helper_repo_name;

use crate::{InvalidRequest, ProtocolError};

/// Longest `Details` text, in bytes.
pub const MAX_DETAILS_BYTES: usize = 4096;
/// Longest `OutputLine`, in bytes.
pub const MAX_OUTPUT_BYTES: usize = 512;
/// Most package lists one `Activity::Lists` names.
pub const MAX_LISTS: usize = 16;
/// Longest event line the app reads, in bytes. Room for `Details` at its worst (every character escaped).
pub const MAX_EVENT_LINE_BYTES: usize = 16 * 1024;

/// One line of helper output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// Something is happening. **Best effort: a `Progress` line can be missing.** The helper writes to the app through
    /// a bounded queue and never waits for the app while pacman runs, so when the app falls behind, a progress line that
    /// finds the queue full is dropped (the helper's journal entry for the job says how many:
    /// `TIDEWISE_EVENTS_DROPPED`). Never count progress lines, never wait for a particular one, and never take the last
    /// one seen, or the lack of one, for a result.
    Progress(Progress),
    /// Which part of the work is starting. Best effort, like `Progress`.
    Step(Step),
    /// Names a clean removed, at most `MAX_REMOVED_NAMES_PER_LINE` a line, sent before `Freed`. Not best effort.
    RemovedFiles(RemovedFiles),
    /// A cache folder a clean left out, sent before anything is removed. Not best effort.
    FolderSkipped(SkippedFolder),
    /// How far the downloads are, from the files pacman is writing: about once a second while a download folder
    /// exists. Best effort, like `Progress`.
    Activity(Activity),
    /// One line pacman printed, for "Show details". Plain text to show, never anything to act on, and never a result:
    /// an `error:` line can appear in a job that then works. Best effort, like `Progress`.
    Output(OutputLine),
    /// Something the user should know did not go as planned. Comes before `Finished`. Not best effort: it waits for
    /// room in the queue, but only inside one budget of 5 seconds in all, shared with `Finished` (so an app that reads
    /// quickly enough gets it; one that does not costs the helper 5 seconds once, and then the helper gives up and
    /// exits). If a notice is lost (no room inside the budget), the helper does not write `Finished` either, so the app
    /// sees "no result" and never a result that hides what it was not told; the outcome is still in the exit code and
    /// the journal.
    Notice(Notice),
    /// What a clean of the package cache removed. Sent right before `Finished`, also when the job stopped part way.
    /// Not best effort, like a `Notice`.
    Freed(Freed),
    /// The last line: it worked, or why not. **The only result.** It waits for room like a `Notice`, inside the same
    /// 5 second budget. If it never arrives (the app stopped reading, fell too far behind, or died), the helper's exit
    /// code (0 ok, 1 the job ended with an error, 2 refused to start: the code is the outcome even when no line could be
    /// delivered) and its journal entry (`TIDEWISE_OUTCOME`) still say how the job ended: silence is neither success
    /// nor failure. A last line that is cut short (no new line at its end) is not a result either. It is never written
    /// after a lost `Notice`.
    Finished(Outcome),
}

/// Things worth telling the user that are not the final result. Fixed texts, only a count as data (or nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// The helper could not write its entry in the system journal. The job went on (the package manager's own
    /// log still records every change).
    AuditEntryNotWritten,
    /// After the run, this many packages of the confirmed list are not installed at the confirmed version
    /// (for example a replacement that was declined, or a change by another package manager in between).
    PackagesNotInstalled(u32),
    /// After the run, this many packages that were installed before it are gone. Nothing in the request asks for a
    /// removal and `--ask 66` declines the ones pacman would do by itself, so this is a tripwire: something else
    /// removed them (a hook, a script, a pacman default that changed).
    PackagesRemoved(u32),
    /// After a removal, this many packages of the confirmed list are still installed.
    RemovalIncomplete(u32),
    /// After a removal, this many packages that were not on the confirmed list are gone.
    RemovedNotListed(u32),
    /// After a real run, the installed lists could not be read, so nothing was compared (question 20).
    RemovalCheckSkipped,
    /// A clean of the cache or a journal trim: this many files on the list had already been removed by something else.
    FilesAlreadyGone(u32),
    /// A clean of the cache or a journal trim: this many files were left alone, no longer a plain file or not removable.
    FilesLeft(u32),
    /// A clean of the cache or a journal trim: this many files were still there after they were removed.
    FilesStillThere(u32),
}

/// What a clean of the package cache or a journal trim removed. Numbers only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Freed {
    /// Package files removed whose space was freed. Signatures are not counted here.
    pub files: u32,
    /// The space of every removed file that had one name only (packages and signatures).
    pub bytes: u64,
    /// Package files removed that have another name (a hard link), so their space is not freed.
    pub linked_files: u32,
}

impl Notice {
    /// The fixed plain-language text for the app to show. The only data in it is the count.
    pub fn plain_text(&self) -> String {
        match self {
            Self::AuditEntryNotWritten => {
                "The helper could not write its entry in the system journal. The package manager's own log still records every change.".to_string()
            }
            Self::PackagesNotInstalled(1) => {
                "1 package from your list was not installed.".to_string()
            }
            Self::PackagesNotInstalled(count) => {
                format!("{count} packages from your list were not installed.")
            }
            Self::PackagesRemoved(1) => "1 package was removed.".to_string(),
            Self::PackagesRemoved(count) => format!("{count} packages were removed."),
            Self::RemovalIncomplete(1) => {
                "1 package from your list is still installed.".to_string()
            }
            Self::RemovalIncomplete(count) => {
                format!("{count} packages from your list are still installed.")
            }
            Self::RemovedNotListed(1) => {
                "1 package that was not on your list was removed.".to_string()
            }
            Self::RemovedNotListed(count) => {
                format!("{count} packages that were not on your list were removed.")
            }
            Self::FilesAlreadyGone(1) => "1 file had already been removed.".to_string(),
            Self::FilesAlreadyGone(count) => {
                format!("{count} files had already been removed.")
            }
            Self::FilesLeft(1) => {
                "1 file was left alone because it could not be removed safely.".to_string()
            }
            Self::FilesLeft(count) => {
                format!("{count} files were left alone because they could not be removed safely.")
            }
            Self::FilesStillThere(1) => {
                "1 file is still there after Tidewise removed it.".to_string()
            }
            Self::FilesStillThere(count) => {
                format!("{count} files are still there after Tidewise removed them.")
            }
            Self::RemovalCheckSkipped => {
                "Tidewise could not check afterwards what pacman changed. The package manager's own log still records every change.".to_string()
            }
        }
    }
}

/// How far along one phase is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    pub phase: Phase,
    pub current: u32,
    pub total: u32,
}

/// The stages of a pacman transaction (to be checked against real pacman output in 5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Checking,
    Downloading,
    Installing,
    Hooks,
}

/// The part of the work that is starting. Codes only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// An update, before the private sync of the package lists.
    GettingLists,
    /// The dry run, the installed list, package details and version comparisons.
    ReadingDetails,
    /// Before pacman's download-only check, which says whether it has any question.
    CheckingChoices,
    /// An update, after the lists are moved into place and before the real run.
    CheckingAgain,
    /// pacman printed that it is checking keys or package integrity.
    VerifyingDownloads,
}

/// How far the downloads are. Numbers, and repository names that pass the helper's rule: no text from the download
/// folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Activity {
    /// The package lists being downloaded, at most `MAX_LISTS`.
    Lists(#[serde(deserialize_with = "at_most_max_lists")] Vec<ListBytes>),
    /// The packages of the confirmed list being downloaded.
    Packages {
        /// The sum of the highest size seen of each package file. Signatures are not counted.
        bytes: u64,
        /// Package files that are complete.
        files_done: u32,
        /// The position in the confirmed list of the package being downloaded, if one is.
        current: Option<u32>,
        /// Bytes this job will fetch in all, as the helper's last dry run said (`%s`, decision 0019). `None` when it
        /// does not know. Left off the line when `None`, so such a reading is the old line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<u64>,
    },
    /// The downloads cannot be measured (a cap was hit, or the folder cannot be read). Never a partial figure.
    Unknown,
}

fn at_most_max_lists<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<ListBytes>, D::Error> {
    let lists = Vec::<ListBytes>::deserialize(from)?;
    if lists.len() > MAX_LISTS {
        return Err(D::Error::custom("too many package lists"));
    }
    Ok(lists)
}

/// One package list being downloaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListBytes {
    pub repo: RepoName,
    pub bytes: u64,
    pub done: bool,
}

/// A repository name that passes the helper's rule (`is_helper_repo_name`), also when read back from a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoName(String);

impl RepoName {
    /// `None` if `name` is not a repository name the helper accepts.
    pub fn new(name: &str) -> Option<Self> {
        is_helper_repo_name(name).then(|| Self(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RepoName {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(&name).ok_or("not a repository name")
    }
}

impl From<RepoName> for String {
    fn from(name: RepoName) -> Self {
        name.0
    }
}

/// One line of pacman's output made safe to show: ANSI escape sequences, control characters (a tab becomes a space)
/// and invisible format characters removed, cut to `MAX_OUTPUT_BYTES` at a character boundary. Also applied when an
/// event is read back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub struct OutputLine(String);

impl OutputLine {
    pub fn from_raw(raw: &str) -> Self {
        let mut text = String::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            let c = match c {
                '\u{1b}' => {
                    skip_escape(&mut chars);
                    continue;
                }
                // The one-character forms of "ESC [" and of "ESC ]" and its like.
                '\u{9b}' => {
                    skip_control_sequence(&mut chars);
                    continue;
                }
                '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => {
                    skip_string(&mut chars);
                    continue;
                }
                '\t' => ' ',
                '\n' => continue,
                other if is_unwanted(other) => continue,
                other => other,
            };
            if text.len() + c.len_utf8() > MAX_OUTPUT_BYTES {
                break;
            }
            text.push(c);
        }
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for OutputLine {
    fn from(raw: String) -> Self {
        Self::from_raw(&raw)
    }
}

impl Serialize for OutputLine {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// The final result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Error(ErrorKind),
}

/// Why nothing (or not everything) happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The request was over the size cap.
    TooLarge,
    /// The request could not be read.
    Malformed,
    /// The app and the helper speak different protocol versions.
    VersionMismatch,
    /// The request failed the allow-list (where, not what).
    Invalid(InvalidRequest),
    /// The text in argv was not the summary of the request (T-02).
    SummaryMismatch,
    /// The helper's own dry run is not the list the user confirmed (T-09).
    TransactionChanged,
    /// A plain install was asked for while updates are pending (T-11).
    SystemOutOfDate,
    /// pacman's database lock is held by someone else (T-10).
    DatabaseLocked,
    /// The helper's dry run answered a provider question nobody had answered in the request (golden rule 10).
    ProviderNotChosen,
    /// pacman ran and failed; its words, cleaned and capped.
    PacmanFailed(Details),
    /// The request is well formed and allowed by the protocol, but this helper does not do it: "update system and
    /// install" (decision 0010). Nothing runs.
    ActionNotSupported,
    /// pacman's download-only check printed a line the helper does not know, so it stopped before changing anything
    /// (fail closed, WBS 6.20). The lines are pacman's, cleaned and capped.
    UnrecognisedOutput(Details),
    /// A package on the list is installed in a newer version than the one that would be installed. Tidewise does not
    /// downgrade (WBS 6.20). Nothing was changed.
    DowngradeNotSupported(Downgrade),
    /// pacman's `DBPath` is not `/var/lib/pacman/`, which is all Tidewise's checks are built for (review R-01 of
    /// 6.20a). The line says what pacman gave. Nothing was run.
    UnsupportedDatabaseLocation(Details),
    /// The helper itself stopped the job for one of its own reasons: a closed code, no free text (WBS 6.7a). pacman's own
    /// failures stay `PacmanFailed`.
    HelperStopped(StopReason),
    /// The helper's own checks of a removal refused it (decision 0021). Nothing was changed.
    RemovalRefused(RemovalRefusal),
}

/// Why a removal was refused. Only `Protected` carries a name: root can see a fact the app could not, so the app's own
/// dry run might not reproduce it. For the others the app runs its dry run again and reads the names there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalRefusal {
    /// A target is not an installed package.
    NotInstalled,
    /// A target names an installed group, whether or not a package has the name too (review 7.4 R-03).
    GroupName,
    /// Something installed needs a target.
    Needed,
    /// pacman's `HoldPkg` question came up.
    Held,
    /// A protected package is a target or in the list.
    Protected(ProtectedPackage),
}

impl RemovalRefusal {
    /// The name in the journal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::GroupName => "group_name",
            Self::Needed => "needed",
            Self::Held => "held",
            Self::Protected(_) => "protected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedPackage {
    pub package: Details,
    pub family: ProtectedKind,
}

/// The families of decision 0021, on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectedKind {
    Core,
    Kernel,
    Bootloader,
    Desktop,
    Audio,
    Network,
    Held,
}

/// Why the helper stopped a job on its own account (WBS 6.7a). Every fixed sentence the helper used to send as
/// `PacmanFailed` text is one code here, so the app words each of them. No free text: the only data is the exit status
/// of a pacman that ended without a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    InstalledListUnreadable,
    VersionUnreadable,
    VersionsNotCompared,
    UpdatesListUnreadable,
    OutputTooLong,
    DryRunUnreadable,
    DetailsUnreadable,
    TimedOut,
    SilentExit(u8),
    KilledBySignal,
    PrivateLockLeft,
    ListsFolderUnusable,
    RepositoryStoppedSigning,
    ListUntrusted,
    ListsNotCopied,
    CheckFolderUnexpected,
    WorkFolderUnusable,
    JobFolderUnusable,
    CommandNotBuilt,
    PacmanNotStarted,
    OutputNotRead,
    /// A fact the protected check of a removal needs could not be read.
    ProtectedSetUnreadable,
    /// pacman's lock appeared while the cache was being cleaned, so the clean stopped.
    LockAppeared,
    /// A package cache folder, or a folder above it, is a link.
    CacheFolderLinked,
    /// A package cache folder is not a folder, cannot be read, is not owned by root or others can write to it.
    CacheFolderUnusable,
    /// A package cache folder holds a package repository's database.
    CacheFolderHoldsRepository,
    /// pacman.conf's `CleanMethod` has a value Tidewise does not know, or the package lists it needs could not be read.
    CleanRulesUnreadable,
    /// Something was installed, upgraded or removed while the cache was being cleaned, so the clean stopped.
    InstalledListChanged,
    /// `pacman-conf CacheDir` names more cache folders than a clean takes.
    TooManyCacheFolders,
    /// A journal folder, or a folder above it, is a link.
    JournalFolderLinked,
    /// A journal folder is not a folder, cannot be listed, is not owned by root, others can write to it, or its path
    /// stopped naming the folder that was opened; or neither journal folder is there.
    JournalFolderUnusable,
    /// The machine id could not be read, or `journalctl` did not answer as expected.
    JournalUnreadable,
    /// One requested name is in both journal folders.
    JournalNameInTwoFolders,
}

impl StopReason {
    /// The name on the wire and in the journal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InstalledListUnreadable => "installed_list_unreadable",
            Self::VersionUnreadable => "version_unreadable",
            Self::VersionsNotCompared => "versions_not_compared",
            Self::UpdatesListUnreadable => "updates_list_unreadable",
            Self::OutputTooLong => "output_too_long",
            Self::DryRunUnreadable => "dry_run_unreadable",
            Self::DetailsUnreadable => "details_unreadable",
            Self::TimedOut => "timed_out",
            Self::SilentExit(_) => "silent_exit",
            Self::KilledBySignal => "killed_by_signal",
            Self::PrivateLockLeft => "private_lock_left",
            Self::ListsFolderUnusable => "lists_folder_unusable",
            Self::RepositoryStoppedSigning => "repository_stopped_signing",
            Self::ListUntrusted => "list_untrusted",
            Self::ListsNotCopied => "lists_not_copied",
            Self::CheckFolderUnexpected => "check_folder_unexpected",
            Self::WorkFolderUnusable => "work_folder_unusable",
            Self::JobFolderUnusable => "job_folder_unusable",
            Self::CommandNotBuilt => "command_not_built",
            Self::PacmanNotStarted => "pacman_not_started",
            Self::OutputNotRead => "output_not_read",
            Self::ProtectedSetUnreadable => "protected_set_unreadable",
            Self::LockAppeared => "lock_appeared",
            Self::CacheFolderLinked => "cache_folder_linked",
            Self::CacheFolderUnusable => "cache_folder_unusable",
            Self::CacheFolderHoldsRepository => "cache_folder_holds_repository",
            Self::CleanRulesUnreadable => "clean_rules_unreadable",
            Self::InstalledListChanged => "installed_list_changed",
            Self::TooManyCacheFolders => "too_many_cache_folders",
            Self::JournalFolderLinked => "journal_folder_linked",
            Self::JournalFolderUnusable => "journal_folder_unusable",
            Self::JournalUnreadable => "journal_unreadable",
            Self::JournalNameInTwoFolders => "journal_name_in_two_folders",
        }
    }

    /// The English sentence the helper used to send as pacman's words; the app shows it under "Technical details".
    pub fn technical_text(&self) -> String {
        match self {
            Self::InstalledListUnreadable => {
                "pacman's list of installed packages could not be read.".to_string()
            }
            Self::VersionUnreadable => "a package version has characters Tidewise does not accept, so nothing was changed.".to_string(),
            Self::VersionsNotCompared => {
                "two package versions could not be compared, so nothing was changed.".to_string()
            }
            Self::UpdatesListUnreadable => "pacman's list of updates could not be read.".to_string(),
            Self::OutputTooLong => "pacman printed more than the helper reads.".to_string(),
            Self::DryRunUnreadable => "pacman's dry run could not be read.".to_string(),
            Self::DetailsUnreadable => "pacman's package details could not be read.".to_string(),
            Self::TimedOut => "pacman was stopped because it took too long.".to_string(),
            Self::SilentExit(code) => format!("pacman stopped without a message (exit status {code})."),
            Self::KilledBySignal => "pacman was stopped by a signal.".to_string(),
            Self::PrivateLockLeft => "An earlier update was interrupted and left a lock in Tidewise's own copy of the package lists. Nothing was changed. Please restart the computer, then try again.".to_string(),
            Self::ListsFolderUnusable => {
                "the helper's private folder for the package lists could not be used.".to_string()
            }
            Self::RepositoryStoppedSigning => "A repository stopped signing its package list, so the refreshed list was not used. Nothing was changed. Refreshing by hand with pacman -Syy would leave pacman unable to read that list.".to_string(),
            Self::ListUntrusted => {
                "a refreshed package list was not a file the helper could trust.".to_string()
            }
            Self::ListsNotCopied => {
                "the helper could not copy the refreshed package lists.".to_string()
            }
            Self::CheckFolderUnexpected => "The helper's own folder for this check was not as expected, so Tidewise stopped. Nothing was changed. Please try again. If it happens again, restart the computer.".to_string(),
            Self::WorkFolderUnusable => "the helper's work folder could not be used.".to_string(),
            Self::JobFolderUnusable => "the helper's job folder could not be used.".to_string(),
            Self::CommandNotBuilt => "the helper could not build a pacman command.".to_string(),
            Self::PacmanNotStarted => "pacman could not be started.".to_string(),
            Self::OutputNotRead => "the helper could not read pacman's output.".to_string(),
            Self::ProtectedSetUnreadable => "the facts Tidewise uses to recognise protected packages could not be read, so nothing was changed.".to_string(),
            Self::LockAppeared => "another program started using the package database, so the helper stopped removing files.".to_string(),
            Self::CacheFolderLinked => "the package cache folder, or a folder above it, is a link, so nothing was removed.".to_string(),
            Self::CacheFolderUnusable => "the package cache folder could not be used: it must be a folder owned by root that only root can write to, so nothing was removed.".to_string(),
            Self::CacheFolderHoldsRepository => "the package cache folder also holds a package repository, so nothing was removed.".to_string(),
            Self::CleanRulesUnreadable => "pacman's setting for cleaning the cache (CleanMethod), or the package lists it needs, could not be read, so nothing was removed.".to_string(),
            Self::InstalledListChanged => "the list of installed packages changed, so the helper stopped removing files.".to_string(),
            Self::TooManyCacheFolders => "pacman is set to use more than 16 package cache folders, so nothing was removed.".to_string(),
            Self::JournalFolderLinked => "the journal folder, or a folder above it, is a link, so nothing was removed.".to_string(),
            Self::JournalFolderUnusable => "the journal folder could not be used: it must be a folder owned by root that only root can write to, so nothing was removed.".to_string(),
            Self::JournalUnreadable => "the journal files or their times could not be read, so nothing was removed.".to_string(),
            Self::JournalNameInTwoFolders => "a journal file is in both journal folders, so nothing was removed.".to_string(),
        }
    }

    /// Whether the stop can come from the real run (or the step after it), when packages may already have changed. A
    /// stop that cannot (it comes from a read, a check or a folder, before any package is touched) lets the app say that
    /// nothing was changed. The work folder can: every command uses it.
    pub fn may_follow_the_real_run(&self) -> bool {
        match self {
            Self::TimedOut
            | Self::SilentExit(_)
            | Self::KilledBySignal
            | Self::CommandNotBuilt
            | Self::PacmanNotStarted
            | Self::OutputNotRead
            // Every command runs in the work folder, the `-D` step after a real run included (review 6.7a R-01).
            | Self::WorkFolderUnusable
            // Seen between two removals: some files may already be gone.
            | Self::LockAppeared
            | Self::InstalledListChanged => true,
            Self::InstalledListUnreadable
            | Self::VersionUnreadable
            | Self::VersionsNotCompared
            | Self::UpdatesListUnreadable
            | Self::OutputTooLong
            | Self::DryRunUnreadable
            | Self::DetailsUnreadable
            | Self::PrivateLockLeft
            | Self::ListsFolderUnusable
            | Self::RepositoryStoppedSigning
            | Self::ListUntrusted
            | Self::ListsNotCopied
            | Self::CheckFolderUnexpected
            | Self::JobFolderUnusable
            | Self::ProtectedSetUnreadable
            | Self::CacheFolderLinked
            | Self::CacheFolderUnusable
            | Self::CacheFolderHoldsRepository
            | Self::CleanRulesUnreadable
            | Self::TooManyCacheFolders
            | Self::JournalFolderLinked
            | Self::JournalFolderUnusable
            | Self::JournalUnreadable
            | Self::JournalNameInTwoFolders => false,
        }
    }
}

/// The first package that would be downgraded, in pacman's own words, cleaned like any other (`Details`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Downgrade {
    pub package: Details,
    pub installed: Details,
    pub new: Details,
}

/// pacman's own words for a failure. Control characters (except a new line) and invisible direction marks
/// are removed, and the text is cut to `MAX_DETAILS_BYTES` at a character boundary. Also applied when an
/// event is read back, so a `Details` value is always clean.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub struct Details(String);

impl Details {
    pub fn from_raw(raw: &str) -> Self {
        let mut text = String::new();
        for c in raw.chars() {
            if is_unwanted(c) {
                continue;
            }
            if text.len() + c.len_utf8() > MAX_DETAILS_BYTES {
                break;
            }
            text.push(c);
        }
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// What follows an ESC.
fn skip_escape(chars: &mut Chars<'_>) {
    match chars.next() {
        Some('[') => skip_control_sequence(chars),
        // OSC, DCS, SOS, PM and APC: a string up to a terminator.
        Some(']' | 'P' | 'X' | '^' | '_') => skip_string(chars),
        // Intermediate bytes (as in "ESC ( B"), then one final character.
        Some(' '..='/') => {
            while chars.next_if(|c| matches!(c, ' '..='/')).is_some() {}
            chars.next();
        }
        // A two-character sequence, or an ESC at the end.
        _ => {}
    }
}

/// Parameters and intermediate bytes, then one final character (`@` to `~`).
fn skip_control_sequence(chars: &mut Chars<'_>) {
    while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
    chars.next_if(|c| matches!(c, '@'..='~'));
}

/// Up to BEL, the one-character terminator or "ESC \". A string that never ends takes the rest of the line.
fn skip_string(chars: &mut Chars<'_>) {
    while let Some(c) = chars.next() {
        match c {
            '\u{7}' | '\u{9c}' => return,
            '\u{1b}' => {
                chars.next_if_eq(&'\\');
                return;
            }
            _ => {}
        }
    }
}

/// Control characters (a new line is fine), line and paragraph separators, and the invisible format characters that
/// can reorder or hide text: soft hyphen, zero-width and direction controls, the Arabic, Syriac, Mongolian and other
/// format marks, byte order mark, interlinear annotation, shorthand and musical controls, and the tag characters.
/// Shared by `Details` and `OutputLine`.
fn is_unwanted(c: char) -> bool {
    (c.is_control() && c != '\n')
        || matches!(
            c,
            '\u{ad}'
                | '\u{600}'..='\u{605}'
                | '\u{61c}'
                | '\u{6dd}'
                | '\u{70f}'
                | '\u{890}'..='\u{891}'
                | '\u{8e2}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

impl From<String> for Details {
    fn from(raw: String) -> Self {
        Self::from_raw(&raw)
    }
}

impl Serialize for Details {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl ErrorKind {
    /// The fixed plain-language text for the app to show. Same text whatever the request held; the app puts
    /// the technical words (`Details`) under "Technical details", never here.
    pub fn plain_text(&self) -> &'static str {
        match self {
            Self::TooLarge => "The request was too big for the helper. Nothing was changed.",
            Self::Malformed => "The helper could not read the request. Nothing was changed.",
            Self::VersionMismatch => {
                "Tidewise and its helper are different versions. Please reinstall Tidewise. Nothing was changed."
            }
            Self::Invalid(_) => {
                "The helper refused the request because it was not allowed. Nothing was changed."
            }
            Self::SummaryMismatch => {
                "The text shown in the password window did not match the request. Nothing was changed."
            }
            Self::TransactionChanged => {
                "The packages to change are different from the list you reviewed. Nothing was changed. If the package lists were refreshed in the meantime, please finish with a full system update before installing anything."
            }
            Self::SystemOutOfDate => {
                "Your system has updates waiting, so installing on its own is not safe. Update the system first. Nothing was changed."
            }
            Self::DatabaseLocked => {
                "Another program is using the package database, for example another package manager. Wait until it is done, then try again."
            }
            Self::ProviderNotChosen => {
                "Part of this install can come from more than one package, and the request did not say which one to use. Nothing was changed. Go back and choose again."
            }
            Self::PacmanFailed(_) => {
                "The package manager stopped with an error. The technical details show what it said."
            }
            Self::DowngradeNotSupported(_) => {
                "This would install an older version of a package. Tidewise doesn't downgrade packages, so nothing was changed."
            }
            Self::UnrecognisedOutput(_) => {
                "Tidewise didn't recognise part of pacman's output, so it stopped. Nothing was changed."
            }
            Self::UnsupportedDatabaseLocation(_) => {
                "Tidewise only supports pacman's standard database location for now. Nothing was changed."
            }
            Self::ActionNotSupported => {
                "Tidewise can't update and install in one go. Update your system first, then install. Nothing was changed."
            }
            Self::HelperStopped(_) => {
                "Tidewise's helper stopped this job. The technical details say why."
            }
            Self::RemovalRefused(RemovalRefusal::NotInstalled) => {
                "A package on your list is no longer installed. Nothing was changed."
            }
            Self::RemovalRefused(RemovalRefusal::GroupName) => {
                "A name on your list is also the name of a group of packages, so Tidewise won't remove it. Nothing was changed."
            }
            Self::RemovalRefused(RemovalRefusal::Needed) => {
                "Another installed package needs something on your list, so it cannot be removed. Nothing was changed."
            }
            Self::RemovalRefused(RemovalRefusal::Held) => {
                "A package on this list is in HoldPkg in your pacman settings, so it cannot be removed. Nothing was changed."
            }
            Self::RemovalRefused(RemovalRefusal::Protected(_)) => {
                "A package on your list is protected, so Tidewise does not remove it. Nothing was changed."
            }
        }
    }
}

impl From<ProtocolError> for ErrorKind {
    fn from(error: ProtocolError) -> Self {
        match error {
            ProtocolError::TooLarge => Self::TooLarge,
            ProtocolError::Malformed => Self::Malformed,
            ProtocolError::VersionMismatch => Self::VersionMismatch,
            ProtocolError::Invalid(invalid) => Self::Invalid(invalid),
        }
    }
}

/// Why an event line could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventError {
    TooLarge,
    Malformed,
}

/// The line the helper prints for `event`, without the trailing new line.
pub fn event_line(event: &Event) -> String {
    // These types always serialize; an empty line (which the app cannot read) is the harmless fallback.
    serde_json::to_string(event).unwrap_or_default()
}

/// Reads one line of helper output: exactly one event, nothing after it, unknown keys refused.
pub fn parse_event(line: &str) -> Result<Event, EventError> {
    if line.len() > MAX_EVENT_LINE_BYTES {
        return Err(EventError::TooLarge);
    }
    let event: Event = serde_json::from_str(line).map_err(|_| EventError::Malformed)?;
    // Names and paths are shown, so only what a helper can have sent is read.
    let sound = match &event {
        Event::RemovedFiles(removed) => !removed.names.is_empty() && line_is_valid(&removed.names),
        Event::FolderSkipped(folder) => folder.is_valid(),
        _ => true,
    };
    if sound {
        Ok(event)
    } else {
        Err(EventError::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, Reason};

    fn invalid() -> InvalidRequest {
        InvalidRequest {
            field: Field::Targets,
            index: 0,
            reason: Reason::BadPackageName,
        }
    }

    fn every_refusal() -> Vec<RemovalRefusal> {
        vec![
            RemovalRefusal::NotInstalled,
            RemovalRefusal::GroupName,
            RemovalRefusal::Needed,
            RemovalRefusal::Held,
            RemovalRefusal::Protected(ProtectedPackage {
                package: Details::from_raw("linux"),
                family: ProtectedKind::Kernel,
            }),
        ]
    }

    fn all_error_kinds() -> Vec<ErrorKind> {
        vec![
            ErrorKind::TooLarge,
            ErrorKind::Malformed,
            ErrorKind::VersionMismatch,
            ErrorKind::Invalid(invalid()),
            ErrorKind::SummaryMismatch,
            ErrorKind::TransactionChanged,
            ErrorKind::SystemOutOfDate,
            ErrorKind::DatabaseLocked,
            ErrorKind::ProviderNotChosen,
            ErrorKind::PacmanFailed(Details::from_raw("error: failed to commit transaction")),
            ErrorKind::ActionNotSupported,
            ErrorKind::UnrecognisedOutput(Details::from_raw("something new")),
            ErrorKind::DowngradeNotSupported(downgrade()),
            ErrorKind::UnsupportedDatabaseLocation(Details::from_raw("DBPath = /srv/db")),
            ErrorKind::HelperStopped(StopReason::TimedOut),
        ]
        .into_iter()
        .chain(every_refusal().into_iter().map(ErrorKind::RemovalRefused))
        .collect()
    }

    fn downgrade() -> Downgrade {
        Downgrade {
            package: Details::from_raw("vim"),
            installed: Details::from_raw("9.2-1"),
            new: Details::from_raw("9.1-1"),
        }
    }

    #[test]
    fn a_downgrade_names_the_package_and_both_versions_on_the_wire() {
        let event = Event::Finished(Outcome::Error(
            ErrorKind::DowngradeNotSupported(downgrade()),
        ));
        let line = r#"{"finished":{"error":{"downgrade_not_supported":{"package":"vim","installed":"9.2-1","new":"9.1-1"}}}}"#;
        assert_eq!(event_line(&event), line);
        assert_eq!(parse_event(line), Ok(event));
        let extra = line.replace(r#""new":"9.1-1""#, r#""new":"9.1-1","other":1"#);
        assert_eq!(parse_event(&extra), Err(EventError::Malformed));
    }

    /// WBS 6.20, the human's words.
    #[test]
    fn unrecognised_output_has_exactly_these_words_and_this_line() {
        let kind = ErrorKind::UnrecognisedOutput(Details::from_raw("something new"));
        assert_eq!(
            kind.plain_text(),
            "Tidewise didn't recognise part of pacman's output, so it stopped. Nothing was changed."
        );
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(kind))),
            r#"{"finished":{"error":{"unrecognised_output":"something new"}}}"#
        );
    }

    /// Review R-01 of 6.20a, the human's words.
    #[test]
    fn an_unsupported_database_location_has_exactly_these_words_and_this_line() {
        let kind = ErrorKind::UnsupportedDatabaseLocation(Details::from_raw("DBPath = /srv/db"));
        assert_eq!(
            kind.plain_text(),
            "Tidewise only supports pacman's standard database location for now. Nothing was changed."
        );
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(kind))),
            r#"{"finished":{"error":{"unsupported_database_location":"DBPath = /srv/db"}}}"#
        );
    }

    fn all_events() -> Vec<Event> {
        let mut events = vec![Event::Finished(Outcome::Ok)];
        for phase in [
            Phase::Checking,
            Phase::Downloading,
            Phase::Installing,
            Phase::Hooks,
        ] {
            events.push(Event::Progress(Progress {
                phase,
                current: 2,
                total: 5,
            }));
        }
        events.push(Event::Notice(Notice::AuditEntryNotWritten));
        events.push(Event::Notice(Notice::PackagesNotInstalled(3)));
        events.push(Event::Notice(Notice::PackagesRemoved(2)));
        events.push(Event::Notice(Notice::RemovalIncomplete(2)));
        events.push(Event::Notice(Notice::RemovedNotListed(2)));
        events.push(Event::Notice(Notice::RemovalCheckSkipped));
        events.push(Event::Notice(Notice::FilesAlreadyGone(2)));
        events.push(Event::Notice(Notice::FilesLeft(2)));
        events.push(Event::Notice(Notice::FilesStillThere(2)));
        events.push(Event::Freed(Freed {
            files: u32::MAX,
            bytes: u64::MAX,
            linked_files: u32::MAX,
        }));
        for step in [
            Step::GettingLists,
            Step::ReadingDetails,
            Step::CheckingChoices,
            Step::CheckingAgain,
            Step::VerifyingDownloads,
        ] {
            events.push(Event::Step(step));
        }
        events.push(Event::Activity(Activity::Lists(vec![list("core", 7)])));
        events.push(Event::Activity(Activity::Packages {
            bytes: u64::MAX,
            files_done: 2,
            current: None,
            total: Some(u64::MAX),
        }));
        events.push(Event::Activity(Activity::Unknown));
        events.push(Event::Output(OutputLine::from_raw("checking keyring...")));
        events.extend(
            all_error_kinds()
                .into_iter()
                .map(|kind| Event::Finished(Outcome::Error(kind))),
        );
        events
    }

    fn list(repo: &str, bytes: u64) -> ListBytes {
        ListBytes {
            repo: RepoName::new(repo).unwrap(),
            bytes,
            done: true,
        }
    }

    // ---- live progress (WBS 6.17) ----------------------------------------------------------------------

    #[test]
    fn the_progress_detail_lines_look_like_this() {
        for (event, line) in [
            (
                Event::Step(Step::ReadingDetails),
                r#"{"step":"reading_details"}"#,
            ),
            (
                Event::Activity(Activity::Lists(vec![list("core", 130_479)])),
                r#"{"activity":{"lists":[{"repo":"core","bytes":130479,"done":true}]}}"#,
            ),
            (
                Event::Activity(Activity::Packages {
                    bytes: 28_672,
                    files_done: 0,
                    current: Some(0),
                    total: None,
                }),
                r#"{"activity":{"packages":{"bytes":28672,"files_done":0,"current":0}}}"#,
            ),
            (
                Event::Activity(Activity::Unknown),
                r#"{"activity":"unknown"}"#,
            ),
            (
                Event::Output(OutputLine::from_raw("checking keyring...")),
                r#"{"output":"checking keyring..."}"#,
            ),
        ] {
            assert_eq!(event_line(&event), line);
            assert_eq!(parse_event(line), Ok(event), "{line}");
        }
    }

    /// Decision 0019: the total rides in every package reading. Without one the line is exactly the old line.
    #[test]
    fn a_package_reading_carries_the_total_and_one_without_it_is_the_old_line() {
        let with = Event::Activity(Activity::Packages {
            bytes: 28_672,
            files_done: 0,
            current: Some(0),
            total: Some(140_086),
        });
        let line = r#"{"activity":{"packages":{"bytes":28672,"files_done":0,"current":0,"total":140086}}}"#;
        assert_eq!(event_line(&with), line);
        assert_eq!(parse_event(line), Ok(with));

        // An explicit null is the same as none; and the helper's old line still reads, with no total.
        let none = Event::Activity(Activity::Packages {
            bytes: 28_672,
            files_done: 0,
            current: Some(0),
            total: None,
        });
        let old = r#"{"activity":{"packages":{"bytes":28672,"files_done":0,"current":0}}}"#;
        let null =
            r#"{"activity":{"packages":{"bytes":28672,"files_done":0,"current":0,"total":null}}}"#;
        assert_eq!(parse_event(old), Ok(none.clone()));
        assert_eq!(parse_event(null), Ok(none.clone()));
        assert_eq!(event_line(&none), old, "no total: nothing new on the line");
    }

    #[test]
    fn a_total_that_is_not_a_whole_number_of_bytes_is_refused() {
        for total in ["-1", "1.5", "\"7\"", "18446744073709551616"] {
            let line = format!(
                r#"{{"activity":{{"packages":{{"bytes":1,"files_done":0,"current":null,"total":{total}}}}}}}"#
            );
            assert_eq!(parse_event(&line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn a_repository_name_that_breaks_the_helpers_rule_is_refused() {
        for name in ["", "local", "-x", ".x", "a/b", "a b", "extr\u{430}", r"a\n"] {
            let line = format!(
                r#"{{"activity":{{"lists":[{{"repo":"{name}","bytes":1,"done":false}}]}}}}"#
            );
            assert_eq!(parse_event(&line), Err(EventError::Malformed), "{line}");
        }
        assert_eq!(RepoName::new("local"), None);
        assert_eq!(RepoName::new(&"a".repeat(65)), None);
    }

    #[test]
    fn more_lists_than_the_cap_are_refused() {
        let lists = |count: usize| {
            let one = r#"{"repo":"core","bytes":1,"done":false}"#;
            format!(
                r#"{{"activity":{{"lists":[{}]}}}}"#,
                vec![one; count].join(",")
            )
        };
        assert!(parse_event(&lists(MAX_LISTS)).is_ok());
        assert_eq!(
            parse_event(&lists(MAX_LISTS + 1)),
            Err(EventError::Malformed)
        );
    }

    #[test]
    fn unknown_keys_and_values_in_the_new_lines_are_refused() {
        for line in [
            r#"{"step":"making_coffee"}"#,
            r#"{"step":{"reading_details":1}}"#,
            r#"{"activity":{"packages":{"bytes":1,"files_done":0,"current":null,"path":"/x"}}}"#,
            r#"{"activity":{"packages":{"bytes":-1,"files_done":0,"current":null}}}"#,
            r#"{"activity":{"lists":[{"repo":"core","bytes":1,"done":false,"x":1}]}}"#,
            r#"{"activity":"busy"}"#,
            r#"{"output":1}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    // ---- OutputLine ------------------------------------------------------------------------------------

    fn cleaned(raw: &str) -> String {
        OutputLine::from_raw(raw).as_str().to_string()
    }

    #[test]
    fn an_output_line_loses_whole_ansi_sequences() {
        for (raw, plain) in [
            ("a\u{1b}[31mred\u{1b}[0mb", "aredb"),
            ("a\u{1b}[1;38;5;12mb", "ab"),
            ("a\u{9b}31mb", "ab"),
            ("a\u{1b}]0;title\u{7}b", "ab"),
            ("a\u{1b}]8;;http://x\u{1b}\\b", "ab"),
            ("a\u{9d}title\u{9c}b", "ab"),
            ("a\u{1b}Pq#0\u{1b}\\b", "ab"),
            ("a\u{1b}(Bb", "ab"),
            ("a\u{1b}7b", "ab"),
            ("a\u{1b}", "a"),
            ("a\u{1b}[31", "a"),
            ("a\u{1b}]never ends", "a"),
        ] {
            assert_eq!(cleaned(raw), plain, "{raw:?}");
        }
    }

    #[test]
    fn an_output_line_has_no_control_characters_and_a_tab_is_a_space() {
        assert_eq!(cleaned("a\tb\rc\nd\0e\u{7}f\u{7f}g\u{8}h"), "a bcdefgh");
        assert_eq!(
            cleaned("caf\u{e9} \u{20ac} (1/1) x..."),
            "caf\u{e9} \u{20ac} (1/1) x..."
        );
    }

    /// Everything that can hide or reorder text, one of each range of the shared filter.
    const INVISIBLE: [char; 24] = [
        '\u{ad}',
        '\u{600}',
        '\u{61c}',
        '\u{6dd}',
        '\u{70f}',
        '\u{890}',
        '\u{8e2}',
        '\u{180e}',
        '\u{200b}',
        '\u{200f}',
        '\u{2028}',
        '\u{202e}',
        '\u{2060}',
        '\u{2064}',
        '\u{2066}',
        '\u{206f}',
        '\u{feff}',
        '\u{fff9}',
        '\u{110bd}',
        '\u{13430}',
        '\u{1bca0}',
        '\u{1d173}',
        '\u{e0001}',
        '\u{e007f}',
    ];

    #[test]
    fn output_lines_and_details_lose_every_invisible_format_character() {
        for mark in INVISIBLE {
            let raw = format!("a{mark}b");
            assert_eq!(cleaned(&raw), "ab", "{:04x}", u32::from(mark));
            assert_eq!(
                Details::from_raw(&raw).as_str(),
                "ab",
                "{:04x}",
                u32::from(mark)
            );
        }
    }

    #[test]
    fn an_output_line_is_cut_at_its_cap_on_a_character_boundary() {
        for unit in ["x", "\u{e9}", "\u{20ac}", "\u{1f600}"] {
            let line = cleaned(&unit.repeat(MAX_OUTPUT_BYTES));
            assert!(line.len() <= MAX_OUTPUT_BYTES, "{unit}");
            assert!(line.len() > MAX_OUTPUT_BYTES - 4, "{unit}");
        }
    }

    #[test]
    fn an_output_line_read_back_is_cleaned_again() {
        let line = r#"{"output":"a\u001b[31mb\u202ec"}"#;
        assert_eq!(
            parse_event(line),
            Ok(Event::Output(OutputLine::from_raw("abc")))
        );
    }

    // ---- the wire format -------------------------------------------------------------------------------

    #[test]
    fn the_lines_look_like_this() {
        let progress = Event::Progress(Progress {
            phase: Phase::Downloading,
            current: 2,
            total: 5,
        });
        assert_eq!(
            event_line(&progress),
            r#"{"progress":{"phase":"downloading","current":2,"total":5}}"#
        );
        assert_eq!(
            event_line(&Event::Finished(Outcome::Ok)),
            r#"{"finished":"ok"}"#
        );
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(ErrorKind::DatabaseLocked))),
            r#"{"finished":{"error":"database_locked"}}"#
        );
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(ErrorKind::Invalid(
                invalid()
            )))),
            r#"{"finished":{"error":{"invalid":{"field":"targets","index":0,"reason":"bad_package_name"}}}}"#
        );
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(ErrorKind::PacmanFailed(
                Details::from_raw("error: failed")
            )))),
            r#"{"finished":{"error":{"pacman_failed":"error: failed"}}}"#
        );
    }

    #[test]
    fn every_event_survives_a_round_trip_on_one_line() {
        for event in all_events() {
            let line = event_line(&event);
            assert!(!line.is_empty());
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(parse_event(&line), Ok(event.clone()), "{line}");
        }
    }

    #[test]
    fn a_protocol_error_becomes_the_matching_error_kind() {
        assert_eq!(
            ErrorKind::from(ProtocolError::TooLarge),
            ErrorKind::TooLarge
        );
        assert_eq!(
            ErrorKind::from(ProtocolError::Malformed),
            ErrorKind::Malformed
        );
        assert_eq!(
            ErrorKind::from(ProtocolError::VersionMismatch),
            ErrorKind::VersionMismatch
        );
        assert_eq!(
            ErrorKind::from(ProtocolError::Invalid(invalid())),
            ErrorKind::Invalid(invalid())
        );
    }

    // ---- reading lines ---------------------------------------------------------------------------------

    #[test]
    fn bad_lines_are_refused() {
        let ok = event_line(&Event::Finished(Outcome::Ok));
        for line in [
            "",
            "{}",
            "ok",
            r#"{"finished":"fine"}"#,
            r#"{"finished":"ok","more":1}"#,
            r#"{"progress":{"phase":"downloading","current":1,"total":2,"path":"/x"}}"#,
            r#"{"progress":{"phase":"burning","current":1,"total":2}}"#,
            r#"{"progress":{"phase":"hooks","current":-1,"total":2}}"#,
            r#"{"finished":{"error":"disk_on_fire"}}"#,
            &format!("{ok}{ok}"),
            &format!("{ok} x"),
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn the_not_implemented_line_is_no_longer_known() {
        // 5.3a had this result because there were no jobs; 5.3b runs them and removes it. An old helper's line is
        // refused, not guessed at.
        let line = r#"{"finished":{"error":"not_implemented"}}"#;
        assert_eq!(parse_event(line), Err(EventError::Malformed));
    }

    #[test]
    fn the_notice_lines_are_known_events() {
        // 5.3b: a notice comes before the final line when something the user should know did not go as listed.
        for line in [
            r#"{"notice":"audit_entry_not_written"}"#,
            r#"{"notice":{"packages_not_installed":3}}"#,
        ] {
            assert!(parse_event(line).is_ok(), "{line} was refused");
        }
    }

    #[test]
    fn the_removed_notice_line_is_a_known_event() {
        // 5.3c: packages that disappeared during a job. The app must be able to read the line.
        let line = r#"{"notice":{"packages_removed":2}}"#;
        assert!(parse_event(line).is_ok(), "{line} was refused");
    }

    #[test]
    fn the_notice_lines_look_like_this() {
        assert_eq!(
            event_line(&Event::Notice(Notice::AuditEntryNotWritten)),
            r#"{"notice":"audit_entry_not_written"}"#
        );
        assert_eq!(
            event_line(&Event::Notice(Notice::PackagesNotInstalled(3))),
            r#"{"notice":{"packages_not_installed":3}}"#
        );
        assert_eq!(
            event_line(&Event::Notice(Notice::PackagesRemoved(2))),
            r#"{"notice":{"packages_removed":2}}"#
        );
    }

    #[test]
    fn bad_notice_lines_are_refused() {
        for line in [
            r#"{"notice":"nothing"}"#,
            r#"{"notice":{"packages_not_installed":-1}}"#,
            r#"{"notice":{"packages_not_installed":4294967296}}"#,
            r#"{"notice":{"packages_not_installed":"3"}}"#,
            r#"{"notice":{"packages_not_installed":3,"names":["a"]}}"#,
            r#"{"notice":{"packages_removed":-1}}"#,
            r#"{"notice":{"packages_removed":4294967296}}"#,
            r#"{"notice":{"packages_removed":"2"}}"#,
            r#"{"notice":{"packages_removed":2,"names":["vim"]}}"#,
            r#"{"notice":"audit_entry_not_written","more":1}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn a_notice_has_a_fixed_text_and_the_only_data_is_the_count() {
        assert_eq!(
            Notice::PackagesNotInstalled(1).plain_text(),
            "1 package from your list was not installed."
        );
        assert_eq!(
            Notice::PackagesNotInstalled(0).plain_text(),
            "0 packages from your list were not installed."
        );
        assert_eq!(
            Notice::PackagesNotInstalled(u32::MAX).plain_text(),
            "4294967295 packages from your list were not installed."
        );
        assert_eq!(
            Notice::PackagesRemoved(1).plain_text(),
            "1 package was removed."
        );
        assert_eq!(
            Notice::PackagesRemoved(0).plain_text(),
            "0 packages were removed."
        );
        assert_eq!(
            Notice::PackagesRemoved(u32::MAX).plain_text(),
            "4294967295 packages were removed."
        );
        for notice in [
            Notice::AuditEntryNotWritten,
            Notice::PackagesNotInstalled(7),
            Notice::PackagesRemoved(7),
        ] {
            let text = notice.plain_text();
            assert!(text.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{text}");
            assert!(text.ends_with('.'), "{text}");
            assert!(!text.contains('/'), "no paths in {text}");
        }
        assert_ne!(
            Notice::AuditEntryNotWritten.plain_text(),
            Notice::PackagesNotInstalled(1).plain_text()
        );
    }

    #[test]
    fn the_removal_notices_have_these_words_and_lines() {
        for (notice, line, text) in [
            (
                Notice::RemovalIncomplete(1),
                r#"{"notice":{"removal_incomplete":1}}"#,
                "1 package from your list is still installed.",
            ),
            (
                Notice::RemovalIncomplete(3),
                r#"{"notice":{"removal_incomplete":3}}"#,
                "3 packages from your list are still installed.",
            ),
            (
                Notice::RemovedNotListed(1),
                r#"{"notice":{"removed_not_listed":1}}"#,
                "1 package that was not on your list was removed.",
            ),
            (
                Notice::RemovedNotListed(2),
                r#"{"notice":{"removed_not_listed":2}}"#,
                "2 packages that were not on your list were removed.",
            ),
            (
                Notice::RemovalCheckSkipped,
                r#"{"notice":"removal_check_skipped"}"#,
                "Tidewise could not check afterwards what pacman changed. The package manager's own log still records every change.",
            ),
        ] {
            assert_eq!(notice.plain_text(), text);
            assert_eq!(event_line(&Event::Notice(notice)), line);
            assert_eq!(parse_event(line), Ok(Event::Notice(notice)));
        }
        for line in [
            r#"{"notice":{"removal_incomplete":-1}}"#,
            r#"{"notice":{"removed_not_listed":2,"names":["a"]}}"#,
            r#"{"notice":{"removal_check_skipped":1}}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn a_refusal_of_a_removal_is_a_code_and_only_a_protected_one_names_a_package() {
        for (refusal, line, code) in [
            (
                RemovalRefusal::NotInstalled,
                r#"{"finished":{"error":{"removal_refused":"not_installed"}}}"#,
                "not_installed",
            ),
            (
                RemovalRefusal::GroupName,
                r#"{"finished":{"error":{"removal_refused":"group_name"}}}"#,
                "group_name",
            ),
            (
                RemovalRefusal::Needed,
                r#"{"finished":{"error":{"removal_refused":"needed"}}}"#,
                "needed",
            ),
            (
                RemovalRefusal::Held,
                r#"{"finished":{"error":{"removal_refused":"held"}}}"#,
                "held",
            ),
            (
                every_refusal()[4].clone(),
                r#"{"finished":{"error":{"removal_refused":{"protected":{"package":"linux","family":"kernel"}}}}}"#,
                "protected",
            ),
        ] {
            assert_eq!(refusal.code(), code);
            let event = Event::Finished(Outcome::Error(ErrorKind::RemovalRefused(refusal)));
            assert_eq!(event_line(&event), line);
            assert_eq!(parse_event(line), Ok(event));
        }
        for line in [
            r#"{"finished":{"error":{"removal_refused":"made_up"}}}"#,
            r#"{"finished":{"error":{"removal_refused":{"protected":{"package":"a"}}}}}"#,
            r#"{"finished":{"error":{"removal_refused":{"protected":{"package":"a","family":"other"}}}}}"#,
            r#"{"finished":{"error":{"removal_refused":{"protected":{"package":"a","family":"core","x":1}}}}}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    /// The human's words (GATE 1 of 7.4).
    #[test]
    fn a_held_refusal_says_holdpkg() {
        assert_eq!(
            ErrorKind::RemovalRefused(RemovalRefusal::Held).plain_text(),
            "A package on this list is in HoldPkg in your pacman settings, so it cannot be removed. Nothing was changed."
        );
    }

    #[test]
    fn a_line_over_the_cap_is_too_large() {
        let line = " ".repeat(MAX_EVENT_LINE_BYTES + 1);
        assert_eq!(parse_event(&line), Err(EventError::TooLarge));
    }

    #[test]
    fn details_at_their_worst_still_fit_in_a_line() {
        // Every character needs an escape in JSON (a quote becomes two bytes, a new line becomes two).
        for worst in ["\"", "\n"] {
            let details = Details::from_raw(&worst.repeat(MAX_DETAILS_BYTES * 2));
            let event = Event::Finished(Outcome::Error(ErrorKind::PacmanFailed(details)));
            let line = event_line(&event);
            assert!(line.len() <= MAX_EVENT_LINE_BYTES, "{}", line.len());
            assert_eq!(parse_event(&line), Ok(event));
        }
    }

    // ---- the helper's own stops (WBS 6.7a) ----------------------------------------------------------

    /// Every code with its name on the wire, its sentence of before 6.7a (now the technical text) and whether it can
    /// follow the real run.
    fn every_stop() -> Vec<(StopReason, &'static str, &'static str, bool)> {
        use StopReason::*;
        vec![
            (
                InstalledListUnreadable,
                "installed_list_unreadable",
                "pacman's list of installed packages could not be read.",
                false,
            ),
            (
                VersionUnreadable,
                "version_unreadable",
                "a package version has characters Tidewise does not accept, so nothing was changed.",
                false,
            ),
            (
                VersionsNotCompared,
                "versions_not_compared",
                "two package versions could not be compared, so nothing was changed.",
                false,
            ),
            (
                UpdatesListUnreadable,
                "updates_list_unreadable",
                "pacman's list of updates could not be read.",
                false,
            ),
            (
                OutputTooLong,
                "output_too_long",
                "pacman printed more than the helper reads.",
                false,
            ),
            (
                DryRunUnreadable,
                "dry_run_unreadable",
                "pacman's dry run could not be read.",
                false,
            ),
            (
                DetailsUnreadable,
                "details_unreadable",
                "pacman's package details could not be read.",
                false,
            ),
            (
                TimedOut,
                "timed_out",
                "pacman was stopped because it took too long.",
                true,
            ),
            (
                SilentExit(3),
                "silent_exit",
                "pacman stopped without a message (exit status 3).",
                true,
            ),
            (
                KilledBySignal,
                "killed_by_signal",
                "pacman was stopped by a signal.",
                true,
            ),
            (
                PrivateLockLeft,
                "private_lock_left",
                "An earlier update was interrupted and left a lock in Tidewise's own copy of the package lists. Nothing was changed. Please restart the computer, then try again.",
                false,
            ),
            (
                ListsFolderUnusable,
                "lists_folder_unusable",
                "the helper's private folder for the package lists could not be used.",
                false,
            ),
            (
                RepositoryStoppedSigning,
                "repository_stopped_signing",
                "A repository stopped signing its package list, so the refreshed list was not used. Nothing was changed. Refreshing by hand with pacman -Syy would leave pacman unable to read that list.",
                false,
            ),
            (
                ListUntrusted,
                "list_untrusted",
                "a refreshed package list was not a file the helper could trust.",
                false,
            ),
            (
                ListsNotCopied,
                "lists_not_copied",
                "the helper could not copy the refreshed package lists.",
                false,
            ),
            (
                CheckFolderUnexpected,
                "check_folder_unexpected",
                "The helper's own folder for this check was not as expected, so Tidewise stopped. Nothing was changed. Please try again. If it happens again, restart the computer.",
                false,
            ),
            (
                WorkFolderUnusable,
                "work_folder_unusable",
                "the helper's work folder could not be used.",
                // The work folder is used by every command, the `-D` step after a real run included (review 6.7a R-01).
                true,
            ),
            (
                JobFolderUnusable,
                "job_folder_unusable",
                "the helper's job folder could not be used.",
                false,
            ),
            (
                CommandNotBuilt,
                "command_not_built",
                "the helper could not build a pacman command.",
                true,
            ),
            (
                PacmanNotStarted,
                "pacman_not_started",
                "pacman could not be started.",
                true,
            ),
            (
                OutputNotRead,
                "output_not_read",
                "the helper could not read pacman's output.",
                true,
            ),
            (
                ProtectedSetUnreadable,
                "protected_set_unreadable",
                "the facts Tidewise uses to recognise protected packages could not be read, so nothing was changed.",
                false,
            ),
            (
                LockAppeared,
                "lock_appeared",
                "another program started using the package database, so the helper stopped removing files.",
                true,
            ),
            (
                CacheFolderLinked,
                "cache_folder_linked",
                "the package cache folder, or a folder above it, is a link, so nothing was removed.",
                false,
            ),
            (
                CacheFolderUnusable,
                "cache_folder_unusable",
                "the package cache folder could not be used: it must be a folder owned by root that only root can write to, so nothing was removed.",
                false,
            ),
            (
                CacheFolderHoldsRepository,
                "cache_folder_holds_repository",
                "the package cache folder also holds a package repository, so nothing was removed.",
                false,
            ),
            (
                CleanRulesUnreadable,
                "clean_rules_unreadable",
                "pacman's setting for cleaning the cache (CleanMethod), or the package lists it needs, could not be read, so nothing was removed.",
                false,
            ),
            (
                InstalledListChanged,
                "installed_list_changed",
                "the list of installed packages changed, so the helper stopped removing files.",
                true,
            ),
            (
                TooManyCacheFolders,
                "too_many_cache_folders",
                "pacman is set to use more than 16 package cache folders, so nothing was removed.",
                false,
            ),
            (
                JournalFolderLinked,
                "journal_folder_linked",
                "the journal folder, or a folder above it, is a link, so nothing was removed.",
                false,
            ),
            (
                JournalFolderUnusable,
                "journal_folder_unusable",
                "the journal folder could not be used: it must be a folder owned by root that only root can write to, so nothing was removed.",
                false,
            ),
            (
                JournalUnreadable,
                "journal_unreadable",
                "the journal files or their times could not be read, so nothing was removed.",
                false,
            ),
            (
                JournalNameInTwoFolders,
                "journal_name_in_two_folders",
                "a journal file is in both journal folders, so nothing was removed.",
                false,
            ),
        ]
    }

    #[test]
    fn every_stop_has_its_own_name_on_the_wire_and_reads_back() {
        let stops = every_stop();
        assert_eq!(stops.len(), 33);
        for (reason, name, _, _) in stops {
            let event = Event::Finished(Outcome::Error(ErrorKind::HelperStopped(reason)));
            let line = event_line(&event);
            let expected = match reason {
                StopReason::SilentExit(code) => {
                    format!(
                        r#"{{"finished":{{"error":{{"helper_stopped":{{"{name}":{code}}}}}}}}}"#
                    )
                }
                _ => format!(r#"{{"finished":{{"error":{{"helper_stopped":"{name}"}}}}}}"#),
            };
            assert_eq!(line, expected);
            assert_eq!(parse_event(&line), Ok(event));
            assert_eq!(reason.code(), name);
        }
    }

    #[test]
    fn a_stop_carries_no_text_and_nothing_unknown() {
        for line in [
            r#"{"finished":{"error":{"helper_stopped":"made_up"}}}"#,
            r#"{"finished":{"error":{"helper_stopped":"timed_out","text":"x"}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"timed_out":1}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"silent_exit":"x"}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"silent_exit":256}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"silent_exit":-1}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"silent_exit":99999999999999999999}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"silent_exit":1,"more":1}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":{"a":{"b":{"c":1}}}}}}"#,
            r#"{"finished":{"error":{"helper_stopped":null}}}"#,
            r#"{"finished":{"error":{"helper_stopped":""}}}"#,
            r#"{"finished":{"error":{"helper_stopped":["timed_out"]}}}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
        assert_eq!(
            parse_event(r#"{"finished":{"error":{"helper_stopped":{"silent_exit":255}}}}"#),
            Ok(Event::Finished(Outcome::Error(ErrorKind::HelperStopped(
                StopReason::SilentExit(255)
            ))))
        );
    }

    /// The sentences are the ones the helper sent as `PacmanFailed` before 6.7a: the app shows them under "Technical
    /// details" after the code.
    #[test]
    fn every_stop_keeps_its_old_sentence_as_the_technical_text() {
        for (reason, _, text, _) in every_stop() {
            assert_eq!(reason.technical_text(), text, "{reason:?}");
        }
    }

    #[test]
    fn only_the_stops_of_a_running_pacman_can_follow_the_real_run() {
        for (reason, _, _, follows) in every_stop() {
            assert_eq!(reason.may_follow_the_real_run(), follows, "{reason:?}");
        }
        // The exit status never changes the answer.
        assert!(StopReason::SilentExit(0).may_follow_the_real_run());
        assert!(StopReason::SilentExit(255).may_follow_the_real_run());
    }

    #[test]
    fn the_stop_sentences_have_no_paths_and_no_two_codes_share_a_name() {
        let stops = every_stop();
        for (i, (_, a, _, _)) in stops.iter().enumerate() {
            for (_, b, _, _) in stops.iter().skip(i + 1) {
                assert_ne!(a, b);
            }
        }
        let kind = ErrorKind::HelperStopped(StopReason::WorkFolderUnusable);
        let line = event_line(&Event::Finished(Outcome::Error(kind)));
        assert!(line.is_ascii() && !line.contains("/"), "{line}");
    }

    // ---- fixed texts (T-15) ----------------------------------------------------------------------------

    #[test]
    fn every_error_has_a_fixed_plain_text() {
        for kind in all_error_kinds() {
            let text = kind.plain_text();
            assert!(!text.is_empty(), "{kind:?}");
            assert!(text.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{text}");
            assert!(text.ends_with('.'), "{text}");
            assert!(!text.contains('/'), "no paths in {text}");
        }
    }

    #[test]
    fn the_text_does_not_depend_on_what_the_request_or_pacman_said() {
        let other = InvalidRequest {
            field: Field::Transaction,
            index: 9,
            reason: Reason::Duplicate,
        };
        assert_eq!(
            ErrorKind::Invalid(invalid()).plain_text(),
            ErrorKind::Invalid(other).plain_text()
        );
        assert_eq!(
            ErrorKind::PacmanFailed(Details::from_raw("one")).plain_text(),
            ErrorKind::PacmanFailed(Details::from_raw("/etc/shadow two")).plain_text()
        );
    }

    #[test]
    fn different_errors_do_not_share_a_text() {
        let kinds = all_error_kinds();
        for (i, a) in kinds.iter().enumerate() {
            for b in kinds.iter().skip(i + 1) {
                assert_ne!(a.plain_text(), b.plain_text(), "{a:?} / {b:?}");
            }
        }
    }

    #[test]
    fn a_changed_transaction_tells_the_user_to_finish_with_a_full_update() {
        // Decided with the human: the helper's `-Syu --print` refreshes the real package lists first, so a
        // refusal can leave "lists newer than packages" (partial-upgrade-prone). Say what to do.
        let text = ErrorKind::TransactionChanged.plain_text();
        assert!(text.contains("full system update"), "{text}");
        assert!(text.contains("Nothing was changed"), "{text}");
    }

    #[test]
    fn a_locked_database_says_to_wait_and_try_again() {
        let text = ErrorKind::DatabaseLocked.plain_text();
        assert!(text.contains("try again"), "{text}");
    }

    #[test]
    fn an_action_the_helper_does_not_do_has_its_own_code_and_says_what_to_do() {
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(
                ErrorKind::ActionNotSupported
            ))),
            r#"{"finished":{"error":"action_not_supported"}}"#
        );
        assert_eq!(
            ErrorKind::ActionNotSupported.plain_text(),
            "Tidewise can't update and install in one go. Update your system first, then install. Nothing was \
             changed."
        );
    }

    #[test]
    fn an_unnamed_provider_has_its_own_code_and_says_to_choose_again() {
        assert_eq!(
            event_line(&Event::Finished(Outcome::Error(
                ErrorKind::ProviderNotChosen
            ))),
            r#"{"finished":{"error":"provider_not_chosen"}}"#
        );
        let text = ErrorKind::ProviderNotChosen.plain_text();
        assert!(text.contains("Nothing was changed"), "{text}");
        assert!(text.contains("choose again"), "{text}");
    }

    #[test]
    fn an_error_line_holds_no_path_or_text_from_the_request() {
        for kind in all_error_kinds() {
            // These two carry the system's own words: pacman's output, and the `DBPath` of `pacman.conf`. Neither is
            // from the request.
            if matches!(
                kind,
                ErrorKind::PacmanFailed(_) | ErrorKind::UnsupportedDatabaseLocation(_)
            ) {
                continue;
            }
            let line = event_line(&Event::Finished(Outcome::Error(kind)));
            assert!(line.is_ascii() && !line.contains('/'), "{line}");
        }
    }

    // ---- Details ---------------------------------------------------------------------------------------

    #[test]
    fn details_keep_plain_text_and_new_lines() {
        let text = "error: failed to commit transaction (conflicting files)\nerror: x";
        assert_eq!(Details::from_raw(text).as_str(), text);
    }

    #[test]
    fn details_lose_control_characters_and_invisible_marks() {
        let raw =
            "a\u{1b}[31mred\u{1b}[0m\rb\0c\u{7}d\u{7f}e\u{9b}f\u{202e}g\u{200b}h\u{feff}i\u{2028}j";
        assert_eq!(Details::from_raw(raw).as_str(), "a[31mred[0mbcdefghij");
    }

    #[test]
    fn details_are_cut_at_the_cap_on_a_character_boundary() {
        for unit in ["x", "\u{e9}", "\u{20ac}", "\u{1f600}"] {
            let details = Details::from_raw(&unit.repeat(MAX_DETAILS_BYTES));
            assert!(details.as_str().len() <= MAX_DETAILS_BYTES, "{unit}");
            assert!(details.as_str().len() > MAX_DETAILS_BYTES - 4, "{unit}");
            assert!(details.as_str().chars().all(|c| unit.starts_with(c)));
        }
    }

    #[test]
    fn a_megabyte_of_details_is_cut_not_copied() {
        let details = Details::from_raw(&"y".repeat(1_000_000));
        assert_eq!(details.as_str().len(), MAX_DETAILS_BYTES);
    }

    #[test]
    fn details_read_back_from_a_line_are_cleaned_again() {
        let line = r#"{"finished":{"error":{"pacman_failed":"a\u001b[0mb\u0000c"}}}"#;
        assert_eq!(
            parse_event(line),
            Ok(Event::Finished(Outcome::Error(ErrorKind::PacmanFailed(
                Details::from_raw("a[0mbc")
            ))))
        );
    }

    // ---- the package cache (decision 0022) -------------------------------------------------------------

    #[test]
    fn what_was_freed_looks_like_this_and_nothing_unknown_is_read() {
        let event = Event::Freed(Freed {
            files: 3,
            bytes: 1024,
            linked_files: 1,
        });
        let line = r#"{"freed":{"files":3,"bytes":1024,"linked_files":1}}"#;
        assert_eq!(event_line(&event), line);
        assert_eq!(parse_event(line), Ok(event));
        for line in [
            r#"{"freed":{"files":3,"bytes":1024}}"#,
            r#"{"freed":{"files":3,"bytes":1024,"linked_files":1,"names":["a"]}}"#,
            r#"{"freed":{"files":-1,"bytes":1024,"linked_files":0}}"#,
            r#"{"freed":{"files":3,"bytes":1.5,"linked_files":0}}"#,
        ] {
            assert_eq!(parse_event(line), Err(EventError::Malformed), "{line}");
        }
    }

    #[test]
    fn the_cache_notices_have_these_words_and_lines() {
        for (notice, line, text) in [
            (
                Notice::FilesAlreadyGone(1),
                r#"{"notice":{"files_already_gone":1}}"#,
                "1 file had already been removed.",
            ),
            (
                Notice::FilesAlreadyGone(2),
                r#"{"notice":{"files_already_gone":2}}"#,
                "2 files had already been removed.",
            ),
            (
                Notice::FilesLeft(1),
                r#"{"notice":{"files_left":1}}"#,
                "1 file was left alone because it could not be removed safely.",
            ),
            (
                Notice::FilesLeft(2),
                r#"{"notice":{"files_left":2}}"#,
                "2 files were left alone because they could not be removed safely.",
            ),
            (
                Notice::FilesStillThere(1),
                r#"{"notice":{"files_still_there":1}}"#,
                "1 file is still there after Tidewise removed it.",
            ),
            (
                Notice::FilesStillThere(2),
                r#"{"notice":{"files_still_there":2}}"#,
                "2 files are still there after Tidewise removed them.",
            ),
        ] {
            assert_eq!(notice.plain_text(), text);
            assert_eq!(event_line(&Event::Notice(notice)), line);
            assert_eq!(parse_event(line), Ok(Event::Notice(notice)));
        }
    }
}
