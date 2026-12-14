//! The package cache clean (WBS 8.1, decision 0022, threat T-20).
//!
//! The order is the point: lock look -> database location -> the cache folders from `pacman-conf` -> the installed
//! list -> every folder opened and listed -> the helper's own keep-N plan must equal what was confirmed, group by group
//! -> each file removed, with a look at the lock before every one. A refusal removes nothing.

use tidewise_helper_protocol::{CleanPackageCache, ErrorKind, Event};

use crate::flows::{Counts, Step};
use crate::runner::Runner;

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
}

pub(crate) fn clean_job(
    _clean: &CleanPackageCache,
    _runner: &mut dyn Runner,
    _on_event: &mut dyn FnMut(Event),
) -> (Step, Counts) {
    (Err(ErrorKind::ActionNotSupported), Counts::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::{JobResult, run_job};
    use crate::testing::{Fake, TempDir, ok, out};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use tidewise_helper_protocol::{
        Action, Freed, Notice, Outcome, PROTOCOL_VERSION, Request, StopReason,
    };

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

    fn go(request: CleanPackageCache, fake: &mut Fake) -> (JobResult, Vec<Event>) {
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

    #[test]
    fn a_linked_or_writable_folder_stops_the_whole_clean() {
        let temp = TempDir::new("clean-bad-folder");
        let path = usual(&temp);
        let before = names_in(&path);
        let second = folder(&temp.join("second"), &[file("b", "0.5")]);
        symlink(&second, temp.join("link")).unwrap();
        let open = folder(&temp.join("open"), &[]);
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        for (bad, reason) in [
            (temp.join("link"), StopReason::CacheFolderLinked),
            (open, StopReason::CacheFolderUnusable),
        ] {
            let (result, events) = go(whole_plan(), &mut fake(&[&path, &bad], INSTALLED));
            assert_eq!(result.outcome, stopped(reason));
            assert_eq!(events, []);
            assert_eq!(names_in(&path), before);
        }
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
                Event::Notice(Notice::CacheFilesAlreadyGone(1)),
                Event::Notice(Notice::CacheFilesLeft(1)),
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
            [freed(0, 0, 0), Event::Notice(Notice::CacheFilesLeft(3))]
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
}
