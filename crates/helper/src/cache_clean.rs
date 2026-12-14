//! The package cache clean (WBS 8.1, decision 0022, threat T-20).
//!
//! The order is the point: lock look -> database location -> the cache folders from `pacman-conf` -> the installed
//! list -> every folder opened and listed, the unusable ones named and left out -> the helper's own keep-N plan must equal what was confirmed, group by group
//! -> each file removed, with a look at the lock and at the installed list's change time before every one. A refusal
//! removes nothing.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use tidewise_helper_protocol::{
    CleanPackageCache, ErrorKind, Event, FolderProblem, Freed, MAX_REMOVED_NAMES_PER_LINE, Notice,
    RemovedFiles, SkippedFolder, StopReason,
};
use tidewise_pacman::{
    CacheEntry, KeepCount, Ticked, holds_repository, parse_clean_method, parse_sl, plan_clean,
};

use crate::cache_folder::{CacheFolder, FolderNames, FolderRefusal, Removal};
use crate::downloads::{MAX_CACHE_FOLDERS, parse_cache_folders};
use crate::flows::{
    Counts, Step, check_database_location, check_lock, failure_of, read_installed_list,
    runner_failure, stop,
};
use crate::output::installed_versions;
use crate::pacman_args::PacmanCommand;
use crate::runner::{ListStamp, Runner};

/// What a clean did, for the journal: counts only, never a file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheCounts {
    pub keep: u8,
    /// Package files removed, the hard-linked ones among them.
    pub removed: u32,
    /// The space freed: every removed file, signatures too, that had no other name.
    pub freed_bytes: u64,
    /// Package files removed whose data a hard link still holds.
    pub linked: u32,
    pub already_gone: u32,
    pub left_not_a_file: u32,
    pub left_unlink_failed: u32,
    pub still_there: u32,
    /// Cache folders left out.
    pub skipped_folders: u32,
}

pub(crate) fn clean_job(
    clean: &CleanPackageCache,
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
) -> (Step, Counts) {
    let mut skipped = Vec::new();
    let confirmed = confirmed(clean, runner, &mut skipped);
    // Named before anything is removed, and also when the clean is refused.
    for folder in &skipped {
        on_event(Event::FolderSkipped(folder.clone()));
    }
    match confirmed {
        Err(kind) => (Err(kind), Counts::default()),
        Ok((doomed, stamp)) => {
            let (step, mut cache, names) = remove(&doomed, clean.keep, stamp, runner);
            cache.skipped_folders = u32::try_from(skipped.len()).unwrap_or(u32::MAX);
            for names in names.chunks(MAX_REMOVED_NAMES_PER_LINE) {
                on_event(Event::RemovedFiles(RemovedFiles {
                    names: names.to_vec(),
                }));
            }
            report(&cache, on_event);
            (step, Counts::cache(cache))
        }
    }
}

/// An opened folder and the confirmed package files in it.
struct Doomed {
    folder: CacheFolder,
    files: Vec<DoomedFile>,
}

struct DoomedFile {
    /// `None` for a signature whose package file is already gone.
    package: Option<String>,
    signature: Option<String>,
}

/// Everything that must hold before the first removal. The helper works out the list itself; the request only has to
/// match it (golden rule 5).
fn confirmed(
    clean: &CleanPackageCache,
    runner: &mut dyn Runner,
    skipped: &mut Vec<SkippedFolder>,
) -> Result<(Vec<Doomed>, ListStamp), ErrorKind> {
    check_lock(runner)?;
    check_database_location(runner)?;
    // Validated by the protocol already.
    let keep = KeepCount::new(clean.keep).ok_or(ErrorKind::Malformed)?;
    let paths = folder_paths(runner)?;
    let current = versions_to_keep(runner)?;
    // Before `pacman -Q`, so that a change while it is read, or any time after, is seen before a removal.
    let stamp = runner
        .installed_list_stamp()
        .ok_or_else(|| stop(StopReason::InstalledListUnreadable))?;
    let installed =
        read_installed_list(runner).ok_or_else(|| stop(StopReason::InstalledListUnreadable))?;
    let installed: Vec<(String, String)> = installed_versions(&installed)
        .into_iter()
        .map(|(name, version)| (name.to_string(), version.to_string()))
        .collect();

    let ticked_old: BTreeSet<&str> = clean.old_versions.iter().map(String::as_str).collect();
    let ticked_removed: BTreeSet<&str> = clean.removed_apps.iter().map(String::as_str).collect();
    let mut opened = HashSet::new();
    let mut folders = Vec::new();
    let mut listings = Vec::new();

    // Every folder is opened and listed before anything is removed. One that cannot be used is left out and named
    // (review 8.1 R-07).
    for path in paths {
        let (folder, identity, entries) = match open_and_list(&path, runner.cache_folder_owner()) {
            Ok(listed) => listed,
            Err(refusal) => {
                let reason = match refusal {
                    FolderRefusal::Missing => continue,
                    FolderRefusal::Linked => FolderProblem::Linked,
                    FolderRefusal::Unusable => FolderProblem::Unusable,
                    FolderRefusal::HoldsRepository => FolderProblem::HoldsRepository,
                };
                let path = path.display().to_string();
                if !skipped.iter().any(|named| named.path == path) {
                    skipped.push(SkippedFolder { path, reason });
                }
                continue;
            }
        };
        if !opened.insert(identity) {
            continue;
        }
        folders.push(folder);
        listings.push(entries);
    }

    // The same function the app plans with, so both cut a long list at the same place.
    let listings: Vec<&[CacheEntry]> = listings.iter().map(Vec::as_slice).collect();
    let ticked = Ticked {
        old_versions: !ticked_old.is_empty(),
        removed_apps: !ticked_removed.is_empty(),
    };
    let plan = plan_clean(&listings, &installed, &current, keep, ticked);
    let doomed = folders
        .into_iter()
        .zip(plan.folders)
        .map(|(folder, files)| Doomed {
            folder,
            files: files
                .old_versions
                .into_iter()
                .chain(files.removed_apps)
                .map(|file| DoomedFile {
                    package: (!file.lone_signature).then_some(file.package.file_name),
                    signature: file.signature.map(|signature| signature.file_name),
                })
                .collect(),
        })
        .collect();

    // With no folder left to clean, the first one's reason is the answer.
    if let (true, Some(first)) = (opened.is_empty(), skipped.first()) {
        return Err(stop(match first.reason {
            FolderProblem::Linked => StopReason::CacheFolderLinked,
            FolderProblem::Unusable => StopReason::CacheFolderUnusable,
            FolderProblem::HoldsRepository => StopReason::CacheFolderHoldsRepository,
        }));
    }

    // A ticked group must be exactly the helper's group. An unticked one is empty on both sides.
    let differs = |ticked: &BTreeSet<&str>, planned: &BTreeSet<String>| {
        !ticked
            .iter()
            .copied()
            .eq(planned.iter().map(String::as_str))
    };
    if differs(&ticked_old, &plan.old_versions) || differs(&ticked_removed, &plan.removed_apps) {
        return Err(ErrorKind::TransactionChanged);
    }
    Ok((doomed, stamp))
}

/// An opened folder, its device and inode, and what is in it.
type Listed = (CacheFolder, (u64, u64), Vec<CacheEntry>);

/// The folder opened, with its identity and entries. Any of the three failing makes it unusable.
fn open_and_list(path: &Path, owner: u32) -> Result<Listed, FolderRefusal> {
    let folder = CacheFolder::open(path, owner, FolderNames::PackageCache)?;
    let identity = folder.identity().map_err(|_| FolderRefusal::Unusable)?;
    let entries = folder.entries().map_err(|_| FolderRefusal::Unusable)?;
    if holds_repository(&entries) {
        return Err(FolderRefusal::HoldsRepository);
    }
    Ok((folder, identity, entries))
}

/// What `CleanMethod` asks to keep on top of the plan: nothing, or with `KeepCurrent` every version the sync databases
/// name (review 8.1 R-01). A rule that cannot be followed refuses the clean.
fn versions_to_keep(runner: &mut dyn Runner) -> Result<Vec<(String, String)>, ErrorKind> {
    let unreadable = || stop(StopReason::CleanRulesUnreadable);
    let mut read = |command| {
        let output = runner.run(&command, &mut |_| {}).map_err(runner_failure)?;
        if output.exit != Some(0) || output.timed_out || output.truncated {
            return Err(unreadable());
        }
        Ok(output.stdout)
    };
    let method = read(PacmanCommand::CleanMethod)?;
    if !parse_clean_method(&method).map_err(|_| unreadable())? {
        return Ok(Vec::new());
    }
    let list = parse_sl(&read(PacmanCommand::SyncList)?).map_err(|_| unreadable())?;
    // No names at all means the lists were not read, not that nothing is current.
    if list.is_empty() {
        return Err(unreadable());
    }
    Ok(list)
}

/// The folders pacman keeps packages in, from `pacman-conf`.
fn folder_paths(runner: &mut dyn Runner) -> Result<Vec<PathBuf>, ErrorKind> {
    let output = runner
        .run(&PacmanCommand::CacheFolders, &mut |_| {})
        .map_err(runner_failure)?;
    if output.exit != Some(0) || output.timed_out || output.truncated {
        return Err(failure_of(&output));
    }
    // Never cut to the first ones: the app must be told of every folder.
    if output.stdout.lines().count() > MAX_CACHE_FOLDERS {
        return Err(stop(StopReason::TooManyCacheFolders));
    }
    parse_cache_folders(&output.stdout).ok_or_else(|| stop(StopReason::CacheFolderUnusable))
}

/// Removes the files one by one, with a look before each at pacman's lock and at whether the installed list is still
/// what the plan was made from (`stamp`). A package that could not be removed keeps its signature. The names are those
/// of the files that went: a package's, or a signature's when no package file went with it (review 8.1 R-08).
fn remove(
    doomed: &[Doomed],
    keep: u8,
    stamp: ListStamp,
    runner: &dyn Runner,
) -> (Step, CacheCounts, Vec<String>) {
    let mut removed = BTreeSet::new();
    let mut counts = CacheCounts {
        keep,
        ..CacheCounts::default()
    };
    let files = doomed
        .iter()
        .flat_map(|in_one| in_one.files.iter().map(|file| (&in_one.folder, file)));
    for (folder, file) in files {
        let mut package_went = false;
        let names = file
            .package
            .iter()
            .map(|package| (package, true))
            .chain(file.signature.iter().map(|signature| (signature, false)));
        for (name, is_package) in names {
            if runner.database_lock_present() {
                return (
                    Err(stop(StopReason::LockAppeared)),
                    counts,
                    names_of(&removed),
                );
            }
            if runner.installed_list_stamp() != Some(stamp) {
                return (
                    Err(stop(StopReason::InstalledListChanged)),
                    counts,
                    names_of(&removed),
                );
            }
            let removal = folder.remove(name);
            counts.add(removal, is_package);
            let went = matches!(removal, Removal::Removed { .. } | Removal::RemovedLinked);
            if went && !package_went {
                removed.insert(name.clone());
            }
            package_went |= went && is_package;
            let package_stays = is_package
                && !matches!(
                    removal,
                    Removal::Removed { .. } | Removal::RemovedLinked | Removal::AlreadyGone
                );
            if package_stays {
                break;
            }
        }
    }
    (Ok(()), counts, names_of(&removed))
}

/// Each name once, and no signature beside its own package (the two can go from two folders).
fn names_of(removed: &BTreeSet<String>) -> Vec<String> {
    removed
        .iter()
        .filter(|name| {
            name.strip_suffix(".sig")
                .is_none_or(|package| !removed.contains(package))
        })
        .cloned()
        .collect()
}

impl CacheCounts {
    pub(crate) fn add(&mut self, removal: Removal, is_package: bool) {
        let one = |count: &mut u32| *count = count.saturating_add(1);
        match removal {
            Removal::Removed { freed_bytes } => {
                self.freed_bytes = self.freed_bytes.saturating_add(freed_bytes);
                if is_package {
                    one(&mut self.removed);
                }
            }
            Removal::RemovedLinked => {
                if is_package {
                    one(&mut self.removed);
                    one(&mut self.linked);
                }
            }
            Removal::AlreadyGone => one(&mut self.already_gone),
            Removal::NotAFile | Removal::Replaced => one(&mut self.left_not_a_file),
            Removal::Failed => one(&mut self.left_unlink_failed),
            Removal::StillThere => one(&mut self.still_there),
        }
    }
}

/// What was freed, then a notice for each count the app must tell. Sent also when the clean stopped midway.
pub(crate) fn report(counts: &CacheCounts, on_event: &mut dyn FnMut(Event)) {
    on_event(Event::Freed(Freed {
        files: counts.removed.saturating_sub(counts.linked),
        bytes: counts.freed_bytes,
        linked_files: counts.linked,
    }));
    let left = counts
        .left_not_a_file
        .saturating_add(counts.left_unlink_failed);
    for (count, notice) in [
        (
            counts.already_gone,
            Notice::FilesAlreadyGone(counts.already_gone),
        ),
        (left, Notice::FilesLeft(left)),
        (
            counts.still_there,
            Notice::FilesStillThere(counts.still_there),
        ),
    ] {
        if count > 0 {
            on_event(Event::Notice(notice));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::{JobResult, run_job};
    use crate::testing::{Fake, TempDir, ok, out};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tidewise_helper_protocol::{Action, MAX_CLEAN_FILES, Outcome, PROTOCOL_VERSION, Request};

    const INSTALLED: &str = "a 3.0-1\npacman 7.1-1\n";

    fn file(name: &str, version: &str) -> String {
        format!("{name}-{version}-1-any.pkg.tar.zst")
    }

    fn folder(path: &Path, files: &[String]) -> PathBuf {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        for name in files {
            fs::write(path.join(name), "data").unwrap();
        }
        path.to_path_buf()
    }

    /// `a` is installed at 3.0 and has two older files (the oldest signed); `b` is a removed app, signed. A part file
    /// and a download folder are beside them.
    fn usual(temp: &TempDir) -> PathBuf {
        let mut files = vec![file("a", "1.0"), file("a", "2.0"), file("a", "3.0")];
        files.push(format!("{}.sig", file("a", "1.0")));
        files.push(file("b", "1.0"));
        files.push(format!("{}.sig", file("b", "1.0")));
        files.push(format!("{}.part", file("c", "1.0")));
        let path = folder(&temp.join("pkg"), &files);
        fs::create_dir(path.join("download-AbCd12")).unwrap();
        path
    }

    fn names_in(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn clean(keep: u8, old_versions: &[String], removed_apps: &[String]) -> CleanPackageCache {
        CleanPackageCache {
            keep,
            old_versions: old_versions.to_vec(),
            removed_apps: removed_apps.to_vec(),
        }
    }

    fn whole_plan() -> CleanPackageCache {
        clean(
            1,
            &[file("a", "1.0"), file("a", "2.0")],
            &[file("b", "1.0")],
        )
    }

    fn fake(folders: &[&Path], installed: &str) -> Fake {
        let mut fake = Fake::new(vec![ok(installed)]);
        let lines: String = folders
            .iter()
            .map(|path| format!("{}/\n", path.display()))
            .collect();
        fake.cache_folders = ok(&lines);
        fake
    }

    /// The run without the removed names, which have their own tests.
    fn go(request: CleanPackageCache, fake: &mut Fake) -> (JobResult, Vec<Event>) {
        let (result, mut events) = go_all(request, fake);
        events.retain(|event| !matches!(event, Event::RemovedFiles(_)));
        (result, events)
    }

    fn go_all(request: CleanPackageCache, fake: &mut Fake) -> (JobResult, Vec<Event>) {
        let request = Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::CleanPackageCache(request),
        };
        let mut events = Vec::new();
        let result = run_job(&request, fake, &mut |event| events.push(event));
        (result, events)
    }

    fn stopped(reason: StopReason) -> Outcome {
        Outcome::Error(ErrorKind::HelperStopped(reason))
    }

    /// The disk space of the named files.
    fn space(path: &Path, names: &[String]) -> u64 {
        use std::os::unix::fs::MetadataExt;
        names
            .iter()
            .map(|name| fs::metadata(path.join(name)).unwrap().blocks() * 512)
            .sum()
    }

    fn freed(files: u32, bytes: u64, linked_files: u32) -> Event {
        Event::Freed(Freed {
            files,
            bytes,
            linked_files,
        })
    }

    #[test]
    fn a_clean_removes_exactly_the_plan_signatures_included() {
        let temp = TempDir::new("clean-plan");
        let path = usual(&temp);
        let before = names_in(&path);
        let gone = [
            file("a", "1.0"),
            format!("{}.sig", file("a", "1.0")),
            file("a", "2.0"),
            file("b", "1.0"),
            format!("{}.sig", file("b", "1.0")),
        ];
        let bytes = space(&path, &gone);
        let (result, events) = go(whole_plan(), &mut fake(&[&path], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(events, [freed(3, bytes, 0)]);
        let left: Vec<String> = before
            .into_iter()
            .filter(|name| !gone.contains(name))
            .collect();
        assert_eq!(names_in(&path), left);
        assert_eq!(
            result.cache,
            Some(CacheCounts {
                keep: 1,
                removed: 3,
                freed_bytes: bytes,
                ..CacheCounts::default()
            })
        );
    }

    /// A removed app's file whose place in the fixed order is `number`.
    fn gone(number: usize) -> String {
        format!("gone{number:05}-1-1-any.pkg.tar.zst")
    }

    /// The most one clean takes, and the first file past it.
    #[test]
    fn past_the_cap_the_first_five_thousand_go_and_the_rest_wait() {
        let temp = TempDir::new("clean-cap");
        let files: Vec<String> = (0..=MAX_CLEAN_FILES).map(gone).collect();
        let path = folder(&temp.join("pkg"), &files);
        let request = clean(1, &[], &files[..MAX_CLEAN_FILES]);
        let (result, _) = go(request, &mut fake(&[&path], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(names_in(&path), [gone(MAX_CLEAN_FILES)]);
    }

    /// A file that appears between the app's plan and the helper's: after the cut it changes nothing, before it the
    /// list is not the confirmed one.
    #[test]
    fn a_new_file_past_the_cap_changes_nothing_and_one_before_it_refuses() {
        let confirmed: Vec<String> = (1..=MAX_CLEAN_FILES).map(gone).collect();
        for (newcomer, outcome) in [
            (gone(MAX_CLEAN_FILES + 1), Outcome::Ok),
            (gone(0), Outcome::Error(ErrorKind::TransactionChanged)),
        ] {
            let temp = TempDir::new("clean-cap-new");
            let mut files = confirmed.clone();
            files.push(newcomer.clone());
            let path = folder(&temp.join("pkg"), &files);
            let request = clean(1, &[], &confirmed);
            let (result, _) = go(request, &mut fake(&[&path], INSTALLED));
            assert_eq!(result.outcome, outcome, "{newcomer}");
            let left = if outcome == Outcome::Ok {
                1
            } else {
                files.len()
            };
            assert_eq!(names_in(&path).len(), left, "{newcomer}");
        }
    }

    #[test]
    fn a_group_that_was_not_ticked_stays() {
        let temp = TempDir::new("clean-one-group");
        let path = usual(&temp);
        let request = clean(1, &[], &[file("b", "1.0")]);
        let (result, _) = go(request, &mut fake(&[&path], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        let left = names_in(&path);
        assert!(left.contains(&file("a", "1.0")) && left.contains(&file("a", "2.0")));
        assert!(!left.contains(&file("b", "1.0")));
    }

    #[test]
    fn a_list_that_is_not_the_helpers_own_is_refused_and_nothing_goes() {
        let temp = TempDir::new("clean-changed");
        let path = usual(&temp);
        let before = names_in(&path);
        let both = [file("a", "1.0"), file("a", "2.0")];
        let b = [file("b", "1.0")];
        for (why, request) in [
            (
                "a file too many",
                clean(1, &both, &[b[0].clone(), file("x", "1")]),
            ),
            (
                "the installed version",
                clean(1, &[both[0].clone(), both[1].clone(), file("a", "3.0")], &b),
            ),
            ("a file too few", clean(1, &both[..1], &b)),
            (
                "another group",
                clean(1, &[both[0].clone(), both[1].clone(), b[0].clone()], &[]),
            ),
            ("another keep", clean(2, &both, &b)),
        ] {
            let (result, events) = go(request, &mut fake(&[&path], INSTALLED));
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::TransactionChanged),
                "{why}"
            );
            assert_eq!(events, [], "{why}");
            assert_eq!(result.cache, None, "{why}");
            assert_eq!(names_in(&path), before, "{why}");
        }
    }

    #[test]
    fn a_lock_or_a_job_that_cannot_be_checked_removes_nothing() {
        let temp = TempDir::new("clean-refusals");
        let path = usual(&temp);
        let before = names_in(&path);
        let refused = |fake: &mut Fake| {
            let (result, events) = go(whole_plan(), fake);
            assert_eq!(events, []);
            assert_eq!(names_in(&path), before);
            result.outcome
        };

        let mut locked = fake(&[&path], INSTALLED);
        locked.lock = true;
        assert_eq!(
            refused(&mut locked),
            Outcome::Error(ErrorKind::DatabaseLocked)
        );

        let mut moved = fake(&[&path], INSTALLED);
        moved.location = ok("/elsewhere/\n");
        assert!(matches!(
            refused(&mut moved),
            Outcome::Error(ErrorKind::UnsupportedDatabaseLocation(_))
        ));

        let mut unreadable = fake(&[&path], "");
        unreadable.script = vec![out(1, INSTALLED, "error: x\n")].into();
        assert_eq!(
            refused(&mut unreadable),
            stopped(StopReason::InstalledListUnreadable)
        );

        let mut no_folders = fake(&[&path], INSTALLED);
        no_folders.cache_folders = ok("relative\n");
        assert_eq!(
            refused(&mut no_folders),
            stopped(StopReason::CacheFolderUnusable)
        );
    }

    fn skipped(path: &Path, reason: FolderProblem) -> Event {
        Event::FolderSkipped(SkippedFolder {
            // As `pacman-conf` prints it, with the slash.
            path: format!("{}/", path.display()),
            reason,
        })
    }

    /// A linked folder, a folder others can write to and one that cannot be listed, each with a file in it.
    fn unusable_folders(temp: &TempDir) -> [(PathBuf, FolderProblem); 3] {
        let target = folder(&temp.join("target"), &[file("b", "0.5")]);
        symlink(&target, temp.join("link")).unwrap();
        let open = folder(&temp.join("open"), &[file("b", "0.6")]);
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        let unlistable = folder(&temp.join("unlistable"), &[file("b", "0.7")]);
        fs::set_permissions(&unlistable, fs::Permissions::from_mode(0o400)).unwrap();
        [
            (temp.join("link"), FolderProblem::Linked),
            (open, FolderProblem::Unusable),
            (unlistable, FolderProblem::Unusable),
        ]
    }

    /// The temporary folder can only be taken away if it can be listed.
    fn listable(folder: &Path) {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Review 8.1 R-07: each is left out and named, before anything is removed; the usable folder is cleaned.
    #[test]
    fn an_unusable_folder_is_skipped_and_named_and_the_others_are_cleaned() {
        let temp = TempDir::new("clean-skip");
        let path = usual(&temp);
        let [link, open, unlistable] = unusable_folders(&temp);
        let folders = [&link.0, &path, &open.0, &unlistable.0, &open.0];
        let folders = folders.map(PathBuf::as_path);
        let (result, events) = go_all(whole_plan(), &mut fake(&folders, INSTALLED));
        listable(&unlistable.0);
        assert_eq!(result.outcome, Outcome::Ok);
        // Named once each, though `open` is listed twice, and before the names and the count.
        assert_eq!(
            events[..3],
            [
                skipped(&link.0, link.1),
                skipped(&open.0, open.1),
                skipped(&unlistable.0, unlistable.1),
            ]
        );
        assert!(
            matches!(
                events[3..],
                [Event::RemovedFiles(_), Event::Freed(Freed { files: 3, .. })]
            ),
            "{events:?}"
        );
        assert_eq!(result.cache.map(|counts| counts.skipped_folders), Some(3));
        for (left, version) in [("target", "0.5"), ("open", "0.6"), ("unlistable", "0.7")] {
            assert_eq!(names_in(&temp.join(left)), [file("b", version)], "{left}");
        }
    }

    /// Review 8.1 R-01: a repository's packages are not "files of removed apps".
    #[test]
    fn a_folder_that_holds_a_repository_is_skipped_and_the_others_are_cleaned() {
        let temp = TempDir::new("clean-repo");
        let path = usual(&temp);
        let repo = folder(&temp.join("repo"), &[file("b", "0.5")]);
        fs::write(repo.join("own.db.tar.gz"), "x").unwrap();
        // A link alone is not a database.
        symlink("/nowhere", path.join("other.db")).unwrap();

        let (result, events) = go_all(whole_plan(), &mut fake(&[&repo, &path], INSTALLED));

        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(events[0], skipped(&repo, FolderProblem::HoldsRepository));
        assert_eq!(result.cache.map(|counts| counts.skipped_folders), Some(1));
        assert_eq!(names_in(&repo), [file("b", "0.5"), "own.db.tar.gz".into()]);
    }

    #[test]
    fn a_repository_as_the_only_folder_refuses_the_clean() {
        let temp = TempDir::new("clean-repo-only");
        let repo = usual(&temp);
        fs::write(repo.join("own.db"), "x").unwrap();
        let before = names_in(&repo);

        let (result, events) = go_all(whole_plan(), &mut fake(&[&repo], INSTALLED));

        assert_eq!(
            result.outcome,
            stopped(StopReason::CacheFolderHoldsRepository)
        );
        assert_eq!(events, [skipped(&repo, FolderProblem::HoldsRepository)]);
        assert_eq!(names_in(&repo), before);
    }

    #[test]
    fn with_no_usable_folder_the_clean_is_refused_with_the_first_ones_reason() {
        let temp = TempDir::new("clean-skip-all");
        let [link, open, unlistable] = unusable_folders(&temp);
        let missing = temp.join("none");
        for (folders, reason) in [
            (
                vec![&missing, &link.0, &open.0],
                StopReason::CacheFolderLinked,
            ),
            (vec![&open.0, &link.0], StopReason::CacheFolderUnusable),
            (vec![&unlistable.0], StopReason::CacheFolderUnusable),
        ] {
            let folders: Vec<&Path> = folders.into_iter().map(PathBuf::as_path).collect();
            let (result, events) = go_all(whole_plan(), &mut fake(&folders, INSTALLED));
            assert_eq!(result.outcome, stopped(reason), "{folders:?}");
            assert!(
                events
                    .iter()
                    .all(|event| matches!(event, Event::FolderSkipped(_))),
                "{events:?}"
            );
            assert!(!events.is_empty());
        }
        listable(&unlistable.0);
        assert_eq!(names_in(&temp.join("target")), [file("b", "0.5")]);
    }

    /// The app leaves a skipped folder's files out of its list; one that asks for them is out of date.
    #[test]
    fn a_ticked_file_that_sits_in_a_skipped_folder_refuses_the_clean() {
        let temp = TempDir::new("clean-skip-ticked");
        let path = usual(&temp);
        let before = names_in(&path);
        let [_, open, unlistable] = unusable_folders(&temp);
        listable(&unlistable.0);
        let request = clean(1, &[], &[file("b", "0.6"), file("b", "1.0")]);
        let (result, events) = go_all(request, &mut fake(&[&path, &open.0], INSTALLED));
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged)
        );
        assert_eq!(events, [skipped(&open.0, open.1)]);
        assert_eq!(names_in(&path), before);
    }

    #[test]
    fn more_than_sixteen_cache_folders_removes_nothing() {
        let temp = TempDir::new("clean-many-folders");
        let path = usual(&temp);
        let before = names_in(&path);
        let mut many = fake(&[path.as_path(); 17], INSTALLED);
        let (result, events) = go_all(whole_plan(), &mut many);
        assert_eq!(result.outcome, stopped(StopReason::TooManyCacheFolders));
        assert_eq!(events, []);
        assert_eq!(names_in(&path), before);
        let (result, _) = go_all(whole_plan(), &mut fake(&[path.as_path(); 16], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
    }

    /// The names of every `removed_files` event, in order, and how many there were in each.
    fn names_sent(events: &[Event]) -> (Vec<String>, Vec<usize>) {
        let mut names = Vec::new();
        let mut sizes = Vec::new();
        for event in events {
            if let Event::RemovedFiles(removed) = event {
                sizes.push(removed.names.len());
                names.extend(removed.names.iter().cloned());
            }
        }
        (names, sizes)
    }

    /// Review 8.1 R-08. A signature goes with its package and is not named apart; one left alone by an earlier clean
    /// is named by itself; a name in two folders is named once.
    #[test]
    fn the_removed_files_are_named_before_what_was_freed() {
        let temp = TempDir::new("clean-names");
        let path = usual(&temp);
        fs::write(path.join(format!("{}.sig", file("d", "1.0"))), "sig").unwrap();
        let second = folder(&temp.join("second"), &[file("b", "1.0")]);
        let request = clean(
            1,
            &[file("a", "1.0"), file("a", "2.0")],
            &[file("b", "1.0"), file("d", "1.0")],
        );
        let (result, events) = go_all(request, &mut fake(&[&path, &second], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        assert!(
            matches!(events[..], [Event::RemovedFiles(_), Event::Freed(_)]),
            "{events:?}"
        );
        assert_eq!(
            names_sent(&events).0,
            [
                file("a", "1.0"),
                file("a", "2.0"),
                file("b", "1.0"),
                format!("{}.sig", file("d", "1.0")),
            ]
        );
    }

    #[test]
    fn the_names_go_fifty_to_an_event() {
        let temp = TempDir::new("clean-names-many");
        let gone: Vec<String> = (0..120).map(|n| file("b", &format!("1.{n:03}"))).collect();
        let path = folder(&temp.join("pkg"), &gone);
        let (result, events) = go_all(clean(3, &[], &gone), &mut fake(&[&path], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        let (names, sizes) = names_sent(&events);
        assert_eq!((names, sizes), (gone, vec![50, 50, 20]));
    }

    #[test]
    fn a_stopped_clean_names_what_went_and_one_that_removed_nothing_names_nothing() {
        let temp = TempDir::new("clean-names-stop");
        let path = usual(&temp);
        let mut stops = fake(&[&path], INSTALLED);
        stops.lock_appears_after = Some(3);
        let (_, events) = go_all(whole_plan(), &mut stops);
        assert!(
            matches!(events[..], [Event::RemovedFiles(_), Event::Freed(_)]),
            "{events:?}"
        );
        assert_eq!(names_sent(&events).0, [file("a", "1.0")]);

        let mut early = fake(&[&path], INSTALLED);
        early.list_changes_after = Some(1);
        let rest = clean(1, &[file("a", "2.0")], &[file("b", "1.0")]);
        let (_, events) = go_all(rest, &mut early);
        assert_eq!(events, [freed(0, 0, 0)]);
    }

    #[test]
    fn a_missing_folder_is_passed_over_and_one_listed_twice_counts_once() {
        let temp = TempDir::new("clean-twice");
        let path = usual(&temp);
        let missing = temp.join("none");
        let (result, events) = go(
            whole_plan(),
            &mut fake(&[&missing, &path, &path], INSTALLED),
        );
        assert_eq!(result.outcome, Outcome::Ok);
        assert!(matches!(events[..], [Event::Freed(Freed { files: 3, .. })]));
    }

    #[test]
    fn every_folder_keeps_its_own_newest_and_both_copies_of_a_listed_file_go() {
        let temp = TempDir::new("clean-two-folders");
        let one = folder(&temp.join("one"), &[file("a", "1.0"), file("a", "3.0")]);
        // Here 2.0 is the only file of `a`, so it is the newest and stays, though `one` has a newer one.
        let two = folder(&temp.join("two"), &[file("a", "2.0"), file("b", "1.0")]);
        let three = folder(&temp.join("three"), &[file("b", "1.0")]);
        let request = clean(1, &[file("a", "1.0")], &[file("b", "1.0")]);
        let (result, events) = go(request, &mut fake(&[&one, &two, &three], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        assert!(matches!(events[..], [Event::Freed(Freed { files: 3, .. })]));
        assert_eq!(names_in(&one), [file("a", "3.0")]);
        assert_eq!(names_in(&two), [file("a", "2.0")]);
        assert!(names_in(&three).is_empty());
    }

    #[test]
    fn a_lock_that_appears_stops_the_clean_and_says_how_far_it_got() {
        let temp = TempDir::new("clean-lock");
        let path = usual(&temp);
        let first = [file("a", "1.0"), format!("{}.sig", file("a", "1.0"))];
        let bytes = space(&path, &first);
        let mut fake = fake(&[&path], INSTALLED);
        // The look at the start, then one before each of the two files of the first package.
        fake.lock_appears_after = Some(3);
        let (result, events) = go(whole_plan(), &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::LockAppeared));
        assert_eq!(events, [freed(1, bytes, 0)]);
        let left = names_in(&path);
        assert!(left.contains(&file("a", "2.0")) && left.contains(&file("b", "1.0")));
        assert!(!left.contains(&first[0]) && !left.contains(&first[1]));
        assert_eq!(result.cache.map(|counts| counts.removed), Some(1));
    }

    /// Review 8.1 R-02: `pacman -U` or a downgrade can start and end between two looks at the lock.
    #[test]
    fn a_change_of_the_installed_list_stops_the_clean_and_says_how_far_it_got() {
        let temp = TempDir::new("clean-list-changed");
        let path = usual(&temp);
        let first = [file("a", "1.0"), format!("{}.sig", file("a", "1.0"))];
        let bytes = space(&path, &first);
        let mut fake = fake(&[&path], INSTALLED);
        // The look before `pacman -Q`, then one before each of the two files of the first package.
        fake.list_changes_after = Some(3);
        let (result, events) = go(whole_plan(), &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::InstalledListChanged));
        assert_eq!(events, [freed(1, bytes, 0)]);
        let left = names_in(&path);
        assert!(left.contains(&file("a", "2.0")) && left.contains(&file("b", "1.0")));
        assert!(!left.contains(&first[0]) && !left.contains(&first[1]));
    }

    #[test]
    fn a_change_between_the_installed_list_and_the_first_removal_removes_nothing() {
        let temp = TempDir::new("clean-list-early");
        let path = usual(&temp);
        let before = names_in(&path);
        let mut fake = fake(&[&path], INSTALLED);
        fake.list_changes_after = Some(1);
        let (result, events) = go(whole_plan(), &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::InstalledListChanged));
        assert_eq!(events, [freed(0, 0, 0)]);
        assert_eq!(names_in(&path), before);
        // The first look comes before `pacman -Q`, so a change during it is seen too.
        let ran = &fake.ran;
        let listed = ran.iter().position(|c| *c == PacmanCommand::ListInstalled);
        assert!(fake.list_first_look_after.get() <= listed, "{ran:?}");
    }

    #[test]
    fn an_installed_list_that_cannot_be_looked_at_removes_nothing() {
        let temp = TempDir::new("clean-list-unreadable");
        let path = usual(&temp);
        let before = names_in(&path);
        let mut fake = fake(&[&path], INSTALLED);
        fake.list_unreadable = true;
        let (result, events) = go(whole_plan(), &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::InstalledListUnreadable));
        assert_eq!(events, []);
        assert_eq!(names_in(&path), before);
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test changes its own files between the plan and the removals"
    )]
    fn a_file_that_changed_after_the_plan_is_counted_apart_and_keeps_its_signature() {
        let temp = TempDir::new("clean-changed-under");
        let path = usual(&temp);
        let bytes = space(
            &path,
            &[file("a", "1.0"), format!("{}.sig", file("a", "1.0"))],
        );
        let mut fake = fake(&[&path], INSTALLED);
        let folder = path.clone();
        fake.on_lock_look = Some(Box::new(move |look| {
            if look == 1 {
                fs::remove_file(folder.join(file("a", "2.0"))).unwrap();
                fs::remove_file(folder.join(file("b", "1.0"))).unwrap();
                fs::create_dir(folder.join(file("b", "1.0"))).unwrap();
            }
        }));
        let (result, events) = go(whole_plan(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            events,
            [
                freed(1, bytes, 0),
                Event::Notice(Notice::FilesAlreadyGone(1)),
                Event::Notice(Notice::FilesLeft(1)),
            ]
        );
        assert!(names_in(&path).contains(&format!("{}.sig", file("b", "1.0"))));
        let counts = result.cache.unwrap();
        assert_eq!((counts.left_not_a_file, counts.left_unlink_failed), (1, 0));
    }

    #[test]
    fn a_removal_that_fails_is_counted_as_left_for_its_own_cause() {
        let temp = TempDir::new("clean-unlink-failed");
        let path = usual(&temp);
        let before = names_in(&path);
        let mut fake = fake(&[&path], INSTALLED);
        let folder = path.clone();
        fake.on_lock_look = Some(Box::new(move |look| {
            if look == 1 {
                fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
            }
        }));
        let (result, events) = go(whole_plan(), &mut fake);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            events,
            [freed(0, 0, 0), Event::Notice(Notice::FilesLeft(3))]
        );
        assert_eq!(names_in(&path), before);
        let counts = result.cache.unwrap();
        assert_eq!((counts.left_not_a_file, counts.left_unlink_failed), (0, 3));
    }

    #[test]
    fn a_hard_linked_file_is_removed_and_its_space_not_claimed() {
        let temp = TempDir::new("clean-linked");
        let path = folder(&temp.join("pkg"), &[file("b", "1.0")]);
        fs::hard_link(path.join(file("b", "1.0")), temp.join("other")).unwrap();
        let request = clean(3, &[], &[file("b", "1.0")]);
        let (result, events) = go(request, &mut fake(&[&path], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(events, [freed(0, 0, 1)]);
        let counts = result.cache.unwrap();
        assert_eq!((counts.removed, counts.linked), (1, 1));
    }

    /// Review 8.1 R-04: the lone signature goes with its group, and counts as no package file and as no "already gone".
    #[test]
    fn a_signature_left_by_a_stopped_clean_is_removed_with_its_group() {
        let temp = TempDir::new("clean-lone-signature");
        let sig = format!("{}.sig", file("b", "1.0"));
        let path = folder(&temp.join("pkg"), std::slice::from_ref(&sig));
        let bytes = space(&path, std::slice::from_ref(&sig));
        let request = clean(3, &[], &[file("b", "1.0")]);
        let (result, events) = go(request, &mut fake(&[&path], INSTALLED));
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(events, [freed(0, bytes, 0)]);
        assert!(names_in(&path).is_empty());
        let counts = result.cache.unwrap();
        assert_eq!((counts.removed, counts.already_gone), (0, 0));
    }

    /// Review 8.1 R-01: under `KeepCurrent` a version the sync databases name stays, installed or not.
    #[test]
    fn keep_current_keeps_what_the_sync_databases_name() {
        let temp = TempDir::new("clean-keep-current");
        let shared = file("b", "2.0");
        let gone = file("b", "1.0");
        let path = folder(&temp.join("pkg"), &[shared.clone(), gone.clone()]);
        let keep_current = || {
            let mut fake = fake(&[&path], INSTALLED);
            fake.clean_method = ok("KeepInstalled\nKeepCurrent\n");
            fake.sync_list = ok("extra b 2.0-1\n");
            fake
        };

        // A list made without the rule asks for a file the helper keeps.
        let (result, _) = go(
            clean(3, &[], &[gone.clone(), shared.clone()]),
            &mut keep_current(),
        );
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged)
        );
        assert_eq!(names_in(&path).len(), 2);

        let (result, _) = go(
            clean(3, &[], std::slice::from_ref(&gone)),
            &mut keep_current(),
        );
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(names_in(&path), [shared]);
    }

    #[test]
    fn keep_installed_does_not_read_the_sync_list() {
        let temp = TempDir::new("clean-keep-installed");
        let gone = file("b", "1.0");
        let path = folder(&temp.join("pkg"), std::slice::from_ref(&gone));
        let mut fake = fake(&[&path], INSTALLED);
        let (result, _) = go(clean(3, &[], &[gone]), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert!(!fake.sync_list_read);
    }

    #[test]
    fn a_rule_tidewise_cannot_follow_removes_nothing() {
        let temp = TempDir::new("clean-rules");
        let gone = file("b", "1.0");
        let path = folder(&temp.join("pkg"), std::slice::from_ref(&gone));
        for (why, method, list) in [
            ("an unknown value", ok("Banana\n"), ok("extra b 2.0-1\n")),
            ("pacman-conf fails", out(1, "", "error: x\n"), ok("")),
            (
                "the list cannot be read",
                ok("KeepCurrent\n"),
                out(1, "extra b 2.0-1\n", "error: x\n"),
            ),
            ("an empty list", ok("KeepCurrent\n"), ok("")),
            ("a broken list", ok("KeepCurrent\n"), ok("extra b\n")),
        ] {
            let mut fake = fake(&[&path], INSTALLED);
            fake.clean_method = method;
            fake.sync_list = list;
            let (result, events) = go(clean(3, &[], std::slice::from_ref(&gone)), &mut fake);
            assert_eq!(
                result.outcome,
                stopped(StopReason::CleanRulesUnreadable),
                "{why}"
            );
            assert_eq!(events, [], "{why}");
            assert_eq!(names_in(&path), std::slice::from_ref(&gone), "{why}");
        }
    }

    /// Review 8.1 R-05: a file that would not go is said apart, never counted as removed or freed.
    #[test]
    fn a_file_still_there_has_its_own_notice_and_frees_nothing() {
        let mut counts = CacheCounts::default();
        counts.add(Removal::StillThere, true);
        assert_eq!((counts.removed, counts.freed_bytes), (0, 0));
        let mut events = Vec::new();
        report(&counts, &mut |event| events.push(event));
        assert_eq!(
            events,
            [freed(0, 0, 0), Event::Notice(Notice::FilesStillThere(1))]
        );
    }
}
