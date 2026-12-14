//! The journal trim (WBS 8.6, decision 0022 option B, threat T-31).
//!
//! The order is the point: the machine id -> this machine's two journal folders opened by handle -> their archived
//! files listed and each one's header read with `journalctl` -> the folders still the ones opened -> the helper's own
//! plan must equal what was confirmed -> each file removed, only while it is still the file that was looked at. A
//! refusal removes nothing.
//!
//! There is no lock to take. journald renames an active file to a new archived name, which no confirmed list holds, and
//! its own vacuum only unlinks: a file that is gone is reported as gone.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tidewise_helper_protocol::{
    ErrorKind, Event, JournalAge, MAX_REMOVED_NAMES_PER_LINE, RemovedFiles, StopReason, TrimJournal,
};
use tidewise_journal::{
    Age, Content, Header, HeaderError, HeaderFailure, JournalFile, JournalName, parse_header,
    parse_journal_name, parse_machine_id, plan_trim,
};
use tidewise_pacman::EntryKind;

use crate::cache_clean::{CacheCounts, report};
use crate::cache_folder::{CacheFolder, FolderNames, FolderRefusal, Removal};
use crate::flows::{Counts, Step, stop};
use crate::runner::Runner;

/// What a trim did, for the journal: counts only, never a file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JournalCounts {
    /// The age chosen, in days.
    pub age_days: u32,
    /// Files removed, the hard-linked ones among them.
    pub removed: u32,
    pub freed_bytes: u64,
    /// Files removed whose data a hard link still holds.
    pub linked: u32,
    pub already_gone: u32,
    /// Another file under the name, not a plain file, or the removal failed.
    pub left: u32,
    pub still_there: u32,
}

pub(crate) fn trim_job(
    trim: &TrimJournal,
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
) -> (Step, Counts) {
    let confirmed = match confirmed(trim, runner) {
        Ok(confirmed) => confirmed,
        Err(kind) => return (Err(kind), Counts::default()),
    };
    let (counts, names) = remove(&confirmed);
    for names in names.chunks(MAX_REMOVED_NAMES_PER_LINE) {
        on_event(Event::RemovedFiles(RemovedFiles {
            names: names.to_vec(),
        }));
    }
    report(&counts, on_event);
    let journal = JournalCounts {
        age_days: days(trim.age),
        removed: counts.removed,
        freed_bytes: counts.freed_bytes,
        linked: counts.linked,
        already_gone: counts.already_gone,
        left: counts
            .left_not_a_file
            .saturating_add(counts.left_unlink_failed),
        still_there: counts.still_there,
    };
    (Ok(()), Counts::journal(journal))
}

fn planner_age(age: JournalAge) -> Age {
    match age {
        JournalAge::OneWeek => Age::OneWeek,
        JournalAge::TwoWeeks => Age::TwoWeeks,
        JournalAge::OneMonth => Age::OneMonth,
    }
}

fn days(age: JournalAge) -> u32 {
    u32::try_from(planner_age(age).micros() / 86_400_000_000).unwrap_or(u32::MAX)
}

/// One of this machine's journal folders, opened.
struct Folder {
    handle: CacheFolder,
    /// Every entry with the name of an archived file, whatever it is.
    listed: BTreeSet<String>,
}

/// A file of the helper's plan that the request names too.
struct Doomed {
    folder: usize,
    name: String,
    /// The device and inode of the file whose header was read.
    identity: (u64, u64),
}

struct Confirmed {
    folders: Vec<Folder>,
    /// Oldest first.
    doomed: Vec<Doomed>,
    /// Confirmed files that are no longer in either folder.
    already_gone: u32,
}

/// Everything that must hold before the first removal. The helper works out the list itself; the request only has to
/// match it, but for files that are gone (golden rule 5).
fn confirmed(trim: &TrimJournal, runner: &dyn Runner) -> Result<Confirmed, ErrorKind> {
    let places = runner.journal_places();
    let id =
        fs::read_to_string(&places.machine_id).map_err(|_| stop(StopReason::JournalUnreadable))?;
    let id = parse_machine_id(&id).ok_or_else(|| stop(StopReason::JournalUnreadable))?;

    let mut folders = Vec::new();
    // What the planner is told, and where each of those files is.
    let mut files = Vec::new();
    let mut found = BTreeMap::new();
    for root in &places.roots {
        let path = root.join(id);
        let handle = match CacheFolder::open(&path, places.owner, FolderNames::ArchivedJournal) {
            Ok(handle) => handle,
            Err(FolderRefusal::Missing) => continue,
            Err(refusal) => return Err(folder_stop(refusal)),
        };
        let listed = look(
            &handle,
            &path,
            folders.len(),
            runner,
            &mut files,
            &mut found,
        )?;
        // The headers were read by path: it must still name the folder that will be cleaned.
        let again = CacheFolder::open(&path, places.owner, FolderNames::ArchivedJournal)
            .map_err(folder_stop)?;
        let (before, after) = (handle.identity(), again.identity());
        if !matches!((before, after), (Ok(before), Ok(after)) if before == after) {
            return Err(stop(StopReason::JournalFolderUnusable));
        }
        folders.push(Folder { handle, listed });
    }
    // With no folder at all, nothing is known about the confirmed files: never "already gone".
    if folders.is_empty() {
        return Err(stop(StopReason::JournalFolderUnusable));
    }

    let requested: BTreeSet<&str> = trim.files.iter().map(String::as_str).collect();
    let in_folders = |name: &str| {
        folders
            .iter()
            .filter(|folder| folder.listed.contains(name))
            .count()
    };
    if requested.iter().any(|name| in_folders(name) > 1) {
        return Err(stop(StopReason::JournalNameInTwoFolders));
    }

    let plan = plan_trim(&files, planner_age(trim.age), runner.now_us());
    let mut doomed = Vec::new();
    let mut planned = BTreeSet::new();
    for file in &plan.files {
        let Some((folder, name, identity)) = found.remove(&file.path) else {
            return Err(ErrorKind::TransactionChanged);
        };
        if !requested.contains(name.as_str()) {
            return Err(ErrorKind::TransactionChanged);
        }
        planned.insert(name.clone());
        doomed.push(Doomed {
            folder,
            name,
            identity,
        });
    }
    let mut already_gone = 0u32;
    for name in requested.iter().filter(|name| !planned.contains(**name)) {
        // Still there under that name, and not the helper's to remove.
        if in_folders(name) > 0 {
            return Err(ErrorKind::TransactionChanged);
        }
        already_gone = already_gone.saturating_add(1);
    }
    Ok(Confirmed {
        folders,
        doomed,
        already_gone,
    })
}

fn folder_stop(refusal: FolderRefusal) -> ErrorKind {
    stop(match refusal {
        FolderRefusal::Linked => StopReason::JournalFolderLinked,
        _ => StopReason::JournalFolderUnusable,
    })
}

/// Lists one folder and reads the header of each archived file in it. A file with no usable times, or that
/// `journalctl` refuses, is left out of `files`: damaged files are never removed.
fn look(
    handle: &CacheFolder,
    path: &Path,
    folder: usize,
    runner: &dyn Runner,
    files: &mut Vec<JournalFile>,
    found: &mut BTreeMap<PathBuf, (usize, String, (u64, u64))>,
) -> Result<BTreeSet<String>, ErrorKind> {
    let unusable = || stop(StopReason::JournalFolderUnusable);
    let unreadable = || stop(StopReason::JournalUnreadable);
    let mut listed = BTreeSet::new();
    for entry in handle.entries().map_err(|_| unusable())? {
        let name = entry.file_name;
        if !matches!(
            parse_journal_name(&name),
            Some(JournalName::Archived { .. })
        ) {
            continue;
        }
        if entry.kind != EntryKind::File {
            listed.insert(name);
            continue;
        }
        let identity = match handle.file_identity(&name) {
            Ok(identity) => identity,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unusable()),
        };
        let file = path.join(&name);
        let header = match runner.journal_header(&file) {
            Ok(text) => match parse_header(&text) {
                Ok(header) => Some(header),
                Err(HeaderError::Empty | HeaderError::Backwards) => None,
                Err(_) => return Err(unreadable()),
            },
            // journald's vacuum can take a file at any time: then it is simply not there.
            Err(HeaderFailure::Failed) => match handle.file_identity(&name) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                _ => None,
            },
            Err(HeaderFailure::TimedOut | HeaderFailure::Killed | HeaderFailure::NotRun(_)) => {
                return Err(unreadable());
            }
        };
        listed.insert(name.clone());
        if let Some(Header { head_us, tail_us }) = header {
            files.push(JournalFile {
                path: file.clone(),
                disk_bytes: entry.disk_bytes,
                content: Content::Archived { head_us, tail_us },
            });
            found.insert(file, (folder, name, identity));
        }
    }
    Ok(listed)
}

/// Removes the files one by one, each only while it is still the file that was looked at. The names are those of the
/// files that went.
fn remove(confirmed: &Confirmed) -> (CacheCounts, Vec<String>) {
    let mut counts = CacheCounts {
        already_gone: confirmed.already_gone,
        ..CacheCounts::default()
    };
    let mut removed = BTreeSet::new();
    for file in &confirmed.doomed {
        let Some(folder) = confirmed.folders.get(file.folder) else {
            continue;
        };
        let removal = folder.handle.remove_same(&file.name, file.identity);
        counts.add(removal, true);
        if matches!(removal, Removal::Removed { .. } | Removal::RemovedLinked) {
            removed.insert(file.name.clone());
        }
    }
    (counts, removed.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io::ErrorKind as IoKind;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use tidewise_helper_protocol::{
        Action, ErrorKind, Freed, JournalAge, Notice, Outcome, PROTOCOL_VERSION, RemovedFiles,
        Request,
    };
    use tidewise_journal::HeaderFailure;

    use super::*;
    use crate::flows::{JobResult, run_job};
    use crate::runner::JournalPlaces;
    use crate::testing::{Fake, TempDir};

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";
    const DAY: u64 = 86_400_000_000;
    const NOW: u64 = 1_000 * DAY;

    /// The name of the archived system file number `n`.
    fn name(n: u32) -> String {
        format!("system@{ID}-{n:016x}-000660c361ae522b.journal")
    }

    fn user_name(n: u32) -> String {
        format!("user-1000@{ID}-{n:016x}-000660c361ae522b.journal")
    }

    /// A header whose last entry is `days` before now.
    fn header(days: u64) -> String {
        let tail = NOW - days * DAY;
        format!(
            "Head realtime timestamp: x ({:x})\nTail realtime timestamp: x ({tail:x})\n",
            tail - DAY
        )
    }

    /// A machine id file and the two journal roots, each with this machine's folder.
    struct Machine {
        temp: TempDir,
    }

    impl Machine {
        fn new(label: &str) -> Machine {
            let temp = TempDir::new(label);
            fs::write(temp.join("machine-id"), format!("{ID}\n")).unwrap();
            for root in ["var", "run"] {
                folder(&temp.join(root).join(ID));
            }
            Machine { temp }
        }

        fn var(&self) -> PathBuf {
            self.temp.join("var").join(ID)
        }

        fn run(&self) -> PathBuf {
            self.temp.join("run").join(ID)
        }

        /// A file whose header says its last entry is `days` old: the days are written in the file itself.
        fn file(&self, folder: &Path, name: &str, days: u64) -> u64 {
            let path = folder.join(name);
            fs::write(&path, format!("{days}{}", " ".repeat(5000))).unwrap();
            fs::metadata(&path).unwrap().blocks() * 512
        }

        fn fake(&self) -> Fake {
            let mut fake = Fake::new(vec![]);
            fake.journal_places = JournalPlaces {
                machine_id: self.temp.join("machine-id"),
                roots: vec![self.temp.join("var"), self.temp.join("run")],
                owner: fs::metadata("/proc/self").unwrap().uid(),
            };
            fake.journal_header = Box::new(header_in_file);
            fake.now_us = NOW;
            fake
        }
    }

    fn header_in_file(path: &Path) -> Result<String, HeaderFailure> {
        let text = fs::read_to_string(path).map_err(|_| HeaderFailure::Failed)?;
        let days = text.trim().parse().map_err(|_| HeaderFailure::Failed)?;
        Ok(header(days))
    }

    fn folder(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the test removes its own empty folder"
    )]
    fn remove_folder(path: &Path) {
        fs::remove_dir(path).unwrap();
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the test removes its own file, as journald's vacuum would"
    )]
    fn remove(path: &Path) {
        fs::remove_file(path).unwrap();
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the test moves its own files while the job runs"
    )]
    fn rename(from: &Path, to: &Path) {
        fs::rename(from, to).unwrap();
    }

    fn there(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    fn go(files: &[String], fake: &mut Fake) -> (JobResult, Vec<Event>) {
        let request = Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::TrimJournal(TrimJournal {
                age: JournalAge::OneWeek,
                files: files.to_vec(),
            }),
        };
        let mut events = Vec::new();
        let result = run_job(&request, fake, &mut |event| events.push(event));
        (result, events)
    }

    fn freed(files: u32, bytes: u64) -> Event {
        Event::Freed(Freed {
            files,
            bytes,
            linked_files: 0,
        })
    }

    fn removed(names: &[String]) -> Event {
        Event::RemovedFiles(RemovedFiles {
            names: names.to_vec(),
        })
    }

    fn refused(result: &JobResult, events: &[Event], error: ErrorKind, why: &str) {
        assert_eq!(result.outcome, Outcome::Error(error), "{why}");
        assert_eq!(events, [], "{why}");
        assert_eq!(result.journal, None, "{why}");
    }

    #[test]
    fn a_trim_removes_exactly_the_confirmed_files_of_both_folders() {
        let machine = Machine::new("trim-plan");
        let (var, run) = (machine.var(), machine.run());
        let bytes = machine.file(&var, &name(1), 30)
            + machine.file(&var, &user_name(2), 20)
            + machine.file(&run, &name(3), 10);
        let stays = [
            var.join(name(4)),
            var.join("system.journal"),
            var.join("system@000660c361ae522b-0123456789abcdef.journal~"),
        ];
        machine.file(&var, &name(4), 1);
        fs::write(&stays[1], "90").unwrap();
        fs::write(&stays[2], "90").unwrap();
        let other = machine.temp.join("var").join(OTHER_ID);
        folder(&other);
        machine.file(&other, &name(9), 90);

        let confirmed = [name(1), user_name(2), name(3)];
        let (result, events) = go(&confirmed, &mut machine.fake());

        assert_eq!(result.outcome, Outcome::Ok);
        let mut names = confirmed.to_vec();
        names.sort();
        assert_eq!(events, [removed(&names), freed(3, bytes)]);
        for gone in [var.join(name(1)), var.join(user_name(2)), run.join(name(3))] {
            assert!(!there(&gone), "{gone:?}");
        }
        for kept in stays.iter().chain([&other.join(name(9))]) {
            assert!(there(kept), "{kept:?}");
        }
        assert_eq!(
            result.journal,
            Some(JournalCounts {
                age_days: 7,
                removed: 3,
                freed_bytes: bytes,
                ..JournalCounts::default()
            })
        );
    }

    #[test]
    fn a_machine_without_a_run_folder_is_trimmed() {
        let machine = Machine::new("trim-no-run");
        remove_folder(&machine.run());
        let bytes = machine.file(&machine.var(), &name(1), 30);
        let (result, events) = go(&[name(1)], &mut machine.fake());
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(events, [removed(&[name(1)]), freed(1, bytes)]);
    }

    #[test]
    fn a_list_that_is_not_the_helpers_own_is_refused_and_nothing_goes() {
        let machine = Machine::new("trim-changed");
        let var = machine.var();
        machine.file(&var, &name(1), 30);
        machine.file(&var, &name(2), 30);
        machine.file(&var, &name(3), 1);
        fs::write(var.join(name(4)), "damaged").unwrap();
        fs::write(machine.temp.join("precious"), "30").unwrap();
        symlink(machine.temp.join("precious"), var.join(name(5))).unwrap();
        let both = [name(1), name(2)];
        for (why, extra) in [
            ("a file that is not old enough", Some(name(3))),
            ("a damaged file", Some(name(4))),
            ("a link under the name", Some(name(5))),
            ("fewer than the helper's plan", None),
        ] {
            let files = match extra {
                Some(extra) => [both.to_vec(), vec![extra]].concat(),
                None => vec![name(1)],
            };
            let (result, events) = go(&files, &mut machine.fake());
            refused(&result, &events, ErrorKind::TransactionChanged, why);
            for n in 1..=5 {
                assert!(there(&var.join(name(n))), "{why}: {n}");
            }
        }
        assert_eq!(fs::read(machine.temp.join("precious")).unwrap(), b"30");
    }

    /// journald's own vacuum: the list only shrank, which is a notice (decision 0022).
    #[test]
    fn a_confirmed_file_that_is_already_gone_is_a_notice() {
        let machine = Machine::new("trim-gone");
        let bytes = machine.file(&machine.var(), &name(1), 30);
        let (result, events) = go(&[name(1), name(2)], &mut machine.fake());
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            events,
            [
                removed(&[name(1)]),
                freed(1, bytes),
                Event::Notice(Notice::FilesAlreadyGone(1))
            ]
        );
    }

    /// Review 8.6 R-02: the helper's plan is the planner's, so it stops at the oldest thousand too.
    #[test]
    fn with_more_old_files_than_a_request_holds_the_oldest_thousand_go() {
        let machine = Machine::new("trim-rounds");
        let var = machine.var();
        for n in 1..=1_001 {
            machine.file(&var, &name(n), 30);
        }
        let oldest: Vec<String> = (1..=1_000).map(name).collect();
        let (result, _) = go(&oldest, &mut machine.fake());
        assert_eq!(result.outcome, Outcome::Ok);
        assert!(!there(&var.join(name(1))));
        assert!(!there(&var.join(name(1_000))));
        assert!(there(&var.join(name(1_001))));
    }

    /// Review 8.6 R-03: with no journal folder at all, nothing is known about the confirmed files.
    #[test]
    fn a_machine_with_no_journal_folder_refuses_the_trim() {
        let machine = Machine::new("trim-nowhere");
        remove_folder(&machine.var());
        remove_folder(&machine.run());
        let (result, events) = go(&[name(1)], &mut machine.fake());
        refused(
            &result,
            &events,
            stop(StopReason::JournalFolderUnusable),
            "no folder",
        );
    }

    #[test]
    fn one_name_in_both_folders_refuses_the_trim() {
        let machine = Machine::new("trim-twice");
        machine.file(&machine.var(), &name(1), 30);
        machine.file(&machine.run(), &name(1), 30);
        let (result, events) = go(&[name(1)], &mut machine.fake());
        refused(
            &result,
            &events,
            stop(StopReason::JournalNameInTwoFolders),
            "both",
        );
        assert!(there(&machine.var().join(name(1))));
        assert!(there(&machine.run().join(name(1))));
    }

    #[test]
    fn a_header_that_cannot_be_read_as_expected_stops_at_the_first() {
        for (why, answer) in [
            ("a timeout", Err(HeaderFailure::TimedOut)),
            ("a journalctl that was killed", Err(HeaderFailure::Killed)),
            (
                "no journalctl",
                Err(HeaderFailure::NotRun(IoKind::NotFound)),
            ),
            ("output not understood", Ok("something new\n".to_string())),
        ] {
            let machine = Machine::new("trim-header");
            machine.file(&machine.var(), &name(1), 30);
            machine.file(&machine.var(), &name(2), 30);
            let asked = Rc::new(RefCell::new(0));
            let counted = asked.clone();
            let mut fake = machine.fake();
            fake.journal_header = Box::new(move |_| {
                *counted.borrow_mut() += 1;
                answer.clone()
            });
            let (result, events) = go(&[name(1), name(2)], &mut fake);
            refused(&result, &events, stop(StopReason::JournalUnreadable), why);
            assert_eq!(*asked.borrow(), 1, "{why}");
        }
    }

    #[test]
    fn a_machine_id_that_cannot_be_read_refuses_the_trim() {
        let machine = Machine::new("trim-id");
        machine.file(&machine.var(), &name(1), 30);
        for text in ["", "uninitialized\n", "../x\n"] {
            fs::write(machine.temp.join("machine-id"), text).unwrap();
            let (result, events) = go(&[name(1)], &mut machine.fake());
            refused(&result, &events, stop(StopReason::JournalUnreadable), text);
        }
        assert!(there(&machine.var().join(name(1))));
    }

    #[test]
    fn a_linked_or_unsafe_journal_folder_refuses_the_whole_trim() {
        for (why, reason) in [
            ("a linked machine folder", StopReason::JournalFolderLinked),
            ("a linked root", StopReason::JournalFolderLinked),
            ("others can write", StopReason::JournalFolderUnusable),
        ] {
            let machine = Machine::new("trim-folder");
            machine.file(&machine.var(), &name(1), 30);
            let real = machine.temp.join("real");
            folder(&real.join(ID));
            machine.file(&real.join(ID), &name(2), 30);
            let mut fake = machine.fake();
            match why {
                "a linked machine folder" => {
                    remove_folder(&machine.run());
                    symlink(real.join(ID), machine.run()).unwrap();
                }
                "a linked root" => {
                    symlink(&real, machine.temp.join("linked")).unwrap();
                    fake.journal_places.roots[1] = machine.temp.join("linked");
                }
                _ => fs::set_permissions(machine.run(), fs::Permissions::from_mode(0o775)).unwrap(),
            }
            let (result, events) = go(&[name(1), name(2)], &mut fake);
            refused(&result, &events, stop(reason), why);
            assert!(there(&machine.var().join(name(1))), "{why}");
            assert!(there(&real.join(ID).join(name(2))), "{why}");
        }
    }

    /// The window between the plan and the removal, opened while the headers are read.
    #[test]
    fn a_file_swapped_after_it_was_looked_at_is_left_alone() {
        let machine = Machine::new("trim-swap");
        let var = machine.var();
        let bytes = machine.file(&var, &name(1), 30);
        machine.file(&var, &name(2), 30);
        fs::write(machine.temp.join("new"), "30").unwrap();
        let (swapped, new) = (var.join(name(2)), machine.temp.join("new"));
        let mut fake = machine.fake();
        fake.journal_header = Box::new(move |path| {
            let answer = header_in_file(path);
            if path == swapped {
                rename(&new, &swapped);
            }
            answer
        });
        let (result, events) = go(&[name(1), name(2)], &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            events,
            [
                removed(&[name(1)]),
                freed(1, bytes),
                Event::Notice(Notice::FilesLeft(1))
            ]
        );
        assert_eq!(fs::read(var.join(name(2))).unwrap(), b"30");
    }

    #[test]
    fn a_folder_swapped_while_its_headers_are_read_refuses_the_trim() {
        let machine = Machine::new("trim-folder-swap");
        let var = machine.var();
        machine.file(&var, &name(1), 30);
        let spare = machine.temp.join("spare");
        folder(&spare);
        machine.file(&spare, &name(1), 30);
        let (path, moved) = (var.clone(), machine.temp.join("moved"));
        let (spare_path, moved_path) = (spare.clone(), moved.clone());
        let mut fake = machine.fake();
        fake.journal_header = Box::new(move |file| {
            let answer = header_in_file(file);
            rename(&path, &moved_path);
            rename(&spare_path, &path);
            answer
        });
        let (result, events) = go(&[name(1)], &mut fake);
        refused(
            &result,
            &events,
            stop(StopReason::JournalFolderUnusable),
            "swapped",
        );
        assert!(there(&moved.join(name(1))) && there(&var.join(name(1))));
    }

    #[test]
    fn a_file_vacuumed_while_its_header_is_read_counts_as_gone() {
        let machine = Machine::new("trim-vacuumed");
        let var = machine.var();
        let bytes = machine.file(&var, &name(1), 30);
        machine.file(&var, &name(2), 30);
        let vacuumed = var.join(name(2));
        let mut fake = machine.fake();
        fake.journal_header = Box::new(move |path| {
            if path == vacuumed {
                remove(path);
                return Err(HeaderFailure::Failed);
            }
            header_in_file(path)
        });
        let (result, events) = go(&[name(1), name(2)], &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            events,
            [
                removed(&[name(1)]),
                freed(1, bytes),
                Event::Notice(Notice::FilesAlreadyGone(1))
            ]
        );
    }
}
