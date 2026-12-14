//! The Cleaner screen as a state: what was found, what is ticked, which card is open and what runs (WBS 8.5, decision
//! 0022). It words every card from those. No Slint, no threads, no I/O: each press answers with the work to do.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tidewise_core::app_caches::{AppCache, AppCaches, CacheHomeRefusal};
use tidewise_core::cache_tiers::{Tier, Why};
use tidewise_core::delete::Why as Why_;
use tidewise_core::trash::Trash;
use tidewise_core::walk::Counted;
use tidewise_helper_protocol::{ErrorKind, JournalAge, Notice, Outcome, TrimJournal};
use tidewise_journal::{Age, CantRead, Content, Journal, TrimPlan};
use tidewise_pacman::{CacheRefusal, KeepCount, Ticked, parse_cache_name, vercmp};

use crate::clean_run::{CleanEnd, CleanNews, CleanPlanned};
use crate::clean_scan::{NameInTwoFolders, PackageScan, PackagesBlocked, trim_plan};
use crate::clean_view::{
    CardView, Choice, Group, GroupView, LookView, Overview, Press, Row, Running, Section, Stage,
    StageState, View, count, counted, day_month, day_of,
};
use crate::failure_words::{
    CANNOT_PROTECT_JOB, NO_POLKIT_AGENT, NOT_AUTHORISED, locked_words, unknown_result_words,
};
use crate::helper_request::{clean_request, trim_request};
use crate::helper_run::JobEnd;
use crate::job::Job;
use crate::reattach::LockAge;
use crate::size_text::format_size;

const PROMPT_CLOSED: &str = "The password prompt was closed. Nothing was changed.";
const JOIN_JOURNAL_GROUP: &str = "sudo usermod -aG systemd-journal $USER";

/// What one look at the machine found.
#[derive(Debug)]
pub struct Findings {
    pub packages: Result<PackageScan, String>,
    pub caches: Result<AppCaches, CacheHomeRefusal>,
    pub trash: Trash,
    pub journal: Result<Journal, CantRead>,
    pub now_us: u64,
    /// The home folder, to write paths as "~/…".
    pub home: PathBuf,
}

/// What the window must do next.
#[derive(Debug)]
pub enum Work {
    Scan(u64),
    Run(u64, Box<CleanPlanned>),
    OpenApps,
}

#[derive(Default)]
pub struct CleanModel {}

impl CleanModel {
    pub fn opened(&mut self) -> Option<Work> {
        None
    }

    pub fn scanned(&mut self, _number: u64, _findings: Findings) {}

    pub fn toggle_group(&mut self, _group: Group) {}

    pub fn choose_keep(&mut self, _index: usize) {}

    pub fn choose_age(&mut self, _index: usize) {}

    pub fn toggle_row(&mut self, _index: usize) {}

    pub fn press(&mut self, _press: Press) -> Option<Work> {
        None
    }

    pub fn run_news(&mut self, _number: u64, _news: CleanNews) {}

    pub fn running(&self) -> bool {
        false
    }

    pub fn view(&self) -> View {
        View::Scanning
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use tidewise_core::app_caches::CacheDeleted;
    use tidewise_core::cache_tiers::tier_of;
    use tidewise_core::delete::{Deleted, Left};
    use tidewise_core::trash::{Emptied, ItemDeleted, ItemInfo, ItemKind, TrashItem};
    use tidewise_core::trashinfo;
    use tidewise_core::walk::Measured;
    use tidewise_helper_protocol::{ErrorKind, Event, Freed, Outcome, RemovedFiles, parse_request};
    use tidewise_journal::{Content, JournalFile};

    use super::*;
    use crate::testing::TempDir;

    const MB: u64 = 1_000_000;
    /// 15 Dec 2026, noon UTC.
    const NOW: u64 = 1_797_336_000_000_000;
    const DAY: u64 = 86_400_000_000;

    fn file(name: &str, version: &str) -> String {
        format!("{name}-{version}-1-any.pkg.tar.zst")
    }

    /// A package cache of `a` (installed at 3.0) and `b` (not installed), each file 1 block.
    fn packages(temp: &Path) -> PackageScan {
        let folder = temp.join("pkg");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        for name in [
            file("a", "1.0"),
            file("a", "2.0"),
            file("a", "3.0"),
            file("b", "1.0"),
        ] {
            fs::write(folder.join(name), "data").unwrap();
        }
        let owner = fs::metadata("/proc/self").unwrap().uid();
        let installed = vec![("a".to_string(), "3.0-1".to_string())];
        PackageScan::read(&[folder], owner, installed, Vec::new(), None)
    }

    fn cache(name: &str, megabytes: u64, in_use: &[&str]) -> AppCache {
        let (tier, why) = tier_of(name);
        AppCache {
            name: name.into(),
            identity: (1, 1),
            tier,
            why,
            measured: Measured {
                disk_bytes: megabytes * MB,
                files: 10,
                ..Measured::default()
            },
            others_can_write: false,
            in_use: in_use.iter().map(|name| name.to_string()).collect(),
        }
    }

    fn caches() -> AppCaches {
        AppCaches {
            folder: "/home/u/.cache".into(),
            rows: vec![
                cache("Proton", 1, &[]),
                cache("mozilla", 1_100, &["firefox"]),
                cache("thumbnails", 20, &[]),
                cache("yay", 505, &[]),
                cache("google-chrome", 858, &[]),
                cache("mpv", 13, &[]),
            ],
            loose_files: 5,
            loose_bytes: 20_000,
            ..AppCaches::default()
        }
    }

    fn item(name: &str, megabytes: u64, files: u64) -> TrashItem {
        TrashItem {
            trash: "/home/u/.local/share/Trash".into(),
            file_name: name.into(),
            stamp: None,
            original: Some(Path::new("/home/u/Videos").join(name)),
            deleted: Some(trashinfo::Deleted {
                year: 2026,
                month: 12,
                day: 2,
                hour: 1,
                minute: 0,
                second: 0,
            }),
            info: ItemInfo::Read,
            kind: ItemKind::Folder,
            measured: Measured {
                disk_bytes: megabytes * MB,
                files,
                ..Measured::default()
            },
            others_can_write: false,
        }
    }

    fn journal_name(number: u64) -> String {
        format!("system@0123456789abcdef0123456789abcdef-{number:016x}-0000000000000007.journal")
    }

    /// One archived file 40 to 20 days old, one 20 to 10, and the one being written.
    fn journal() -> Journal {
        let archived = |number, from: u64, to: u64| JournalFile {
            path: Path::new("/var/log/journal/m").join(journal_name(number)),
            disk_bytes: 100 * MB,
            content: Content::Archived {
                head_us: NOW - from * DAY,
                tail_us: NOW - to * DAY,
            },
        };
        Journal {
            files: vec![
                archived(1, 40, 20),
                archived(2, 20, 10),
                JournalFile {
                    path: "/var/log/journal/m/system.journal".into(),
                    disk_bytes: 50 * MB,
                    content: Content::Active {
                        head_us: NOW - 10 * DAY,
                        tail_us: NOW,
                    },
                },
            ],
            ..Journal::default()
        }
    }

    fn findings(temp: &Path) -> Findings {
        Findings {
            packages: Ok(packages(temp)),
            caches: Ok(caches()),
            trash: Trash {
                items: vec![item("clip.mp4", 48, 1), item("node_modules", 620, 14_460)],
                ..Trash::default()
            },
            journal: Ok(journal()),
            now_us: NOW,
            home: "/home/u".into(),
        }
    }

    /// A model that has scanned.
    fn scanned(temp: &TempDir) -> CleanModel {
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        model.scanned(number, findings(temp.path()));
        model
    }

    fn overview(model: &CleanModel) -> Overview {
        match model.view() {
            View::Overview(overview) => overview,
            other => panic!("not the overview: {other:?}"),
        }
    }

    fn card(model: &CleanModel) -> CardView {
        match model.view() {
            View::Card(card) => card,
            other => panic!("not a card: {other:?}"),
        }
    }

    fn running(model: &CleanModel) -> Running {
        match model.view() {
            View::Running(running) => running,
            other => panic!("not running: {other:?}"),
        }
    }

    fn planned(work: Option<Work>) -> (u64, CleanPlanned) {
        match work {
            Some(Work::Run(number, planned)) => (number, *planned),
            other => panic!("no run: {other:?}"),
        }
    }

    fn primary(card: &CardView) -> &str {
        card.primary.as_ref().map_or("", |(_, words)| words)
    }

    fn headings(card: &CardView) -> Vec<&str> {
        card.sections.iter().map(|s| s.heading.as_str()).collect()
    }

    fn done(model: &mut CleanModel, number: u64, end: CleanEnd) {
        model.run_news(number, CleanNews::Done(Box::new(end)));
    }

    fn helper_ok() -> Option<(JobEnd, LockAge)> {
        Some((JobEnd::Finished(Outcome::Ok), LockAge::Absent))
    }

    fn removed_folder(name: &str, files: u64, left: &[(&str, Why_)]) -> CacheDeleted {
        CacheDeleted {
            name: name.into(),
            in_use: Vec::new(),
            deleted: Deleted {
                files,
                bytes: files * MB,
                left: left
                    .iter()
                    .map(|(path, why)| Left {
                        path: path.into(),
                        why: *why,
                    })
                    .collect(),
                left_total: left.len() as u64,
                ..Deleted::default()
            },
        }
    }

    #[test]
    fn a_first_open_scans_once() {
        let mut model = CleanModel::default();
        assert_eq!(model.view(), View::Scanning);
        assert!(matches!(model.opened(), Some(Work::Scan(_))));
        assert!(model.opened().is_none());
    }

    #[test]
    fn the_screen_after_a_scan_ticks_what_rebuilds_itself() {
        let temp = TempDir::new("model-overview");
        let shown = overview(&scanned(&temp));
        let titles: Vec<_> = shown
            .groups
            .iter()
            .map(|g| (g.title.as_str(), g.checked))
            .collect();
        assert_eq!(
            titles,
            [
                ("Old package versions", true),
                ("Installers of apps you uninstalled", true),
                ("App caches", true),
            ]
        );
        let caches = &shown.groups[2];
        // google-chrome and thumbnails: mozilla is in use, yay costs a download, mpv is unknown.
        assert_eq!(caches.size, "878.0 MB");
        assert_eq!(
            caches.detail,
            "Thumbnails, shader and web caches. Apps make them again as you use them. 2 of 5 folders are ticked."
        );
        assert_eq!(caches.link, "Show 5 folders");
        assert!(shown.groups[0].password && shown.groups[1].password && !caches.password);
        assert_eq!(
            shown.groups[1].detail,
            "1 app. To install one of them again, it is downloaded again."
        );
        let keeps: Vec<_> = shown.groups[0]
            .picker
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(keeps, ["3", "2", "1"]);
        assert!(
            shown.review.starts_with("Review ") && shown.review.ends_with('…'),
            "{}",
            shown.review
        );

        let look: Vec<_> = shown
            .look
            .iter()
            .map(|l| (l.title.as_str(), l.button.as_str()))
            .collect();
        assert_eq!(
            look,
            [
                ("Trash", "Review…"),
                ("Old system logs", "Review…"),
                ("Apps you don't need", "Open in Apps"),
            ]
        );
        assert_eq!(
            shown.look[0].detail,
            "2 items you deleted, the oldest from 2 Dec. Emptying it deletes your own files for good."
        );
        assert_eq!(shown.look[0].size, "668.0 MB");
        assert!(
            shown.look[1]
                .detail
                .starts_with("The system's record of what happened, from ")
        );
        assert_eq!(shown.look[2].size, "—");
        assert_eq!(shown.empty, None);
    }

    #[test]
    fn what_is_ticked_is_what_the_big_number_counts() {
        let temp = TempDir::new("model-ticks");
        let mut model = scanned(&temp);
        let all = overview(&model).selected;
        model.toggle_group(Group::AppCaches);
        let without_caches = overview(&model).selected;
        assert_ne!(all, without_caches);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        let none = overview(&model);
        assert_eq!((none.selected.as_str(), none.review.as_str()), ("0 B", ""));
        // Keeping one version frees more than keeping three.
        model.toggle_group(Group::OldVersions);
        let three = overview(&model).selected;
        model.choose_keep(2);
        assert_ne!(overview(&model).selected, three);
    }

    #[test]
    fn a_review_lists_exactly_what_goes() {
        let temp = TempDir::new("model-review");
        let mut model = scanned(&temp);
        model.choose_keep(2);
        assert!(model.press(Press::Review).is_none());
        let shown = card(&model);
        assert!(shown.title.starts_with("Remove ") && shown.title.ends_with(" for good?"));
        assert_eq!(
            shown.body,
            [
                "These are deleted, not moved to Trash. Caches come back as apps need them; your own files are not \
              touched."
            ]
        );
        assert_eq!(
            headings(&shown),
            [
                "Old package versions · keep 1 · 1 app, 2 files",
                "Installers of apps you uninstalled · 1 file",
                "App caches · 2 folders, about 20 files",
            ]
        );
        assert_eq!(shown.sections[0].rows[0].title, "a");
        assert_eq!(shown.sections[0].rows[0].detail, "1.0-1 · 2.0-1");
        assert_eq!(
            shown.after,
            ["You'll be asked for your password once, for the package files."]
        );
        assert!(
            shown
                .technical
                .iter()
                .any(|line| line.contains(&file("b", "1.0")))
        );
        assert!(shown.danger && primary(&shown).starts_with("Remove "));

        let (_, planned) = planned(model.press(Press::Confirm));
        let request = parse_request(&planned.helper.unwrap().json).unwrap();
        let tidewise_helper_protocol::Action::CleanPackageCache(clean) = request.action else {
            panic!("not a clean");
        };
        assert_eq!(clean.old_versions, [file("a", "1.0"), file("a", "2.0")]);
        assert_eq!(clean.removed_apps, [file("b", "1.0")]);
        let (_, names) = planned.caches.unwrap();
        let names: BTreeSet<OsString> = names.into_iter().collect();
        assert_eq!(
            names,
            ["google-chrome", "thumbnails"].map(OsString::from).into()
        );
        assert!(planned.measured.contains(&PathBuf::from("/home/u/.cache")));
        assert!(model.running());
    }

    #[test]
    fn caches_alone_ask_for_no_password_and_back_keeps_the_ticks() {
        let temp = TempDir::new("model-caches-only");
        let mut model = scanned(&temp);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        model.press(Press::Review);
        assert!(card(&model).after.is_empty());
        model.press(Press::Back);
        assert!(!overview(&model).groups[0].checked);
        model.press(Press::Review);
        let (_, planned) = planned(model.press(Press::Confirm));
        assert!(planned.helper.is_none() && planned.caches.is_some());
    }

    #[test]
    fn a_closed_password_window_goes_back_to_the_review() {
        let temp = TempDir::new("model-closed");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = CleanEnd {
            helper: Some((JobEnd::PromptClosed, LockAge::Absent)),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        assert!(!model.running());
        let shown = card(&model);
        assert!(shown.danger);
        assert_eq!(
            shown.note,
            "The password prompt was closed. Nothing was changed."
        );
    }

    #[test]
    fn a_changed_package_list_offers_to_review_again() {
        let temp = TempDir::new("model-changed");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = CleanEnd {
            helper: Some((
                JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
                LockAge::Absent,
            )),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Package files changed since you reviewed them");
        assert_eq!(
            shown.body,
            ["Something installed or updated packages in the meantime. Nothing was changed."]
        );
        assert_eq!(primary(&shown), "Review again");
        assert!(!shown.danger);
        let Some(Work::Scan(number)) = model.press(Press::ReviewAgain) else {
            panic!("no scan");
        };
        model.scanned(number, findings(temp.path()));
        assert!(card(&model).danger, "the review, with what is there now");
    }

    #[test]
    fn a_busy_pacman_uses_the_lock_words() {
        let temp = TempDir::new("model-lock");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = CleanEnd {
            helper: Some((
                JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)),
                LockAge::MaybeInUse,
            )),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Another program is changing packages");
        assert_eq!(shown.commands.len(), 2);
        assert_eq!(primary(&shown), "Try again");
    }

    #[test]
    fn the_progress_counts_files_and_never_goes_back() {
        let temp = TempDir::new("model-progress");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        assert_eq!(running(&model).title, "Cleaning…");
        let names = RemovedFiles {
            names: vec![file("a", "1.0")],
        };
        model.run_news(number, CleanNews::Helper(Event::RemovedFiles(names)));
        let first = running(&model);
        assert_eq!(first.summary, "1 of 21 removed");
        assert_eq!(first.stages[0].label, "Package files");
        assert_eq!(first.stages[1].label, "App caches");
        model.run_news(
            number,
            CleanNews::Cache(tidewise_core::app_caches::CacheProgress {
                folder: 0,
                files: 10,
            }),
        );
        let second = running(&model);
        assert!(second.percent >= first.percent);
        assert_eq!(second.stages[0].state, crate::clean_view::StageState::Done);
        assert_eq!(second.summary, "11 of 21 removed");
    }

    #[test]
    fn a_clean_that_finished_says_what_was_measured_and_what_went() {
        let temp = TempDir::new("model-done");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let names = RemovedFiles {
            names: vec![file("a", "1.0"), file("b", "1.0")],
        };
        model.run_news(number, CleanNews::Helper(Event::RemovedFiles(names)));
        let freed = Freed {
            files: 2,
            bytes: 8_192,
            linked_files: 0,
        };
        model.run_news(number, CleanNews::Helper(Event::Freed(freed)));
        let end = CleanEnd {
            helper: helper_ok(),
            caches: Some(Ok(vec![
                removed_folder("google-chrome", 10, &[]),
                removed_folder("thumbnails", 10, &[]),
            ])),
            freed: 1_600 * MB,
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "1.60 GB freed");
        assert_eq!(shown.body, ["Clean-up finished"]);
        assert_eq!(shown.after, ["Measured again after cleaning."]);
        assert_eq!(primary(&shown), "Back to Clean up");
        let rows: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [("Package files", "2 removed"), ("App caches", "2 folders")]
        );
        assert!(shown.technical.iter().any(|line| line == &file("a", "1.0")));
        assert!(matches!(
            model.press(Press::BackToCleanUp),
            Some(Work::Scan(_))
        ));
    }

    #[test]
    fn things_left_are_named_with_their_reason() {
        let temp = TempDir::new("model-left");
        let mut model = scanned(&temp);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let mut chrome = removed_folder("google-chrome", 0, &[]);
        chrome.in_use = vec!["chrome".to_string()];
        let end = CleanEnd {
            caches: Some(Ok(vec![
                chrome,
                removed_folder(
                    "thumbnails",
                    9,
                    &[("thumbnails/large/x.png", Why_::OtherOwner)],
                ),
            ])),
            freed: 770 * MB,
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Clean-up finished, with 2 things left");
        let rows: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "google-chrome",
                    "chrome opened it before cleaning started. Left as it was."
                ),
                (
                    "thumbnails/large/x.png",
                    "Owned by someone else, not you. Tidewise only removes what you own."
                ),
            ]
        );
        assert_eq!(
            shown.after,
            ["Everything else on the list was removed: 770.0 MB freed."]
        );
    }

    #[test]
    fn nothing_removed_is_said_only_when_nothing_went() {
        let temp = TempDir::new("model-nothing");
        let mut model = scanned(&temp);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let mut chrome = removed_folder("google-chrome", 0, &[]);
        chrome.in_use = vec!["chrome".to_string()];
        let end = CleanEnd {
            caches: Some(Ok(vec![chrome])),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        assert_eq!(card(&model).after, ["Nothing was removed."]);
    }

    #[test]
    fn the_app_caches_card_lists_every_folder() {
        let temp = TempDir::new("model-folders");
        let mut model = scanned(&temp);
        model.press(Press::ShowCaches);
        let shown = card(&model);
        assert_eq!(shown.title, "App caches");
        let rows: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.check, row.chip.as_str()))
            .collect();
        // Ticked first, then by size; in use has no checkbox; Proton is not a row.
        assert_eq!(
            rows,
            [
                ("google-chrome", Some(true), ""),
                ("thumbnails", Some(true), ""),
                ("mozilla", None, "In use"),
                ("yay", Some(false), ""),
                ("mpv", Some(false), ""),
            ]
        );
        let details: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|r| r.detail.as_str())
            .collect();
        assert_eq!(
            details[2],
            "In use by firefox. Close it, then press Scan again."
        );
        assert_eq!(
            details[3],
            "Needs a download to rebuild: built packages and their sources."
        );
        assert_eq!(details[4], "Tidewise doesn't know this folder.");
        assert_eq!(
            shown.inset,
            ["Kept, not offered: Proton holds sign-ins or keys."]
        );
        assert_eq!(
            shown.after,
            ["Not looked at: 5 loose files in ~/.cache (20 kB)."]
        );
        model.toggle_row(3);
        assert_eq!(
            card(&model).sections[0]
                .rows
                .iter()
                .filter(|r| r.check == Some(true))
                .count(),
            3
        );
        model.press(Press::Back);
        assert!(
            overview(&model).groups[2]
                .detail
                .ends_with("3 of 5 folders are ticked.")
        );
    }

    #[test]
    fn the_trash_review_names_every_item() {
        let temp = TempDir::new("model-trash");
        let mut model = scanned(&temp);
        model.press(Press::TrashReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Empty the Trash?");
        assert_eq!(
            shown.body,
            [
                "These are files you deleted. Emptying the Trash deletes them for good; they can't be brought back."
            ]
        );
        assert_eq!(
            headings(&shown),
            ["2 items · 14,461 files and folders inside · 668.0 MB"]
        );
        let first = &shown.sections[0].rows[0];
        assert_eq!(first.title, "clip.mp4");
        assert_eq!(first.detail, "from ~/Videos · deleted 2 Dec");
        assert_eq!(primary(&shown), "Delete 2 items for good");
        assert!(shown.danger);
        let (_, planned) = planned(model.press(Press::Confirm));
        assert!(planned.helper.is_none() && planned.trash.is_some());
    }

    #[test]
    fn a_partly_emptied_trash_says_what_stayed() {
        let temp = TempDir::new("model-trash-part");
        let mut model = scanned(&temp);
        model.press(Press::TrashReview);
        let (number, _) = planned(model.press(Press::Confirm));
        let went = |name: &str, gone: bool, not_yours: u64| ItemDeleted {
            trash: "/home/u/.local/share/Trash".into(),
            file_name: name.into(),
            gone,
            deleted: Deleted {
                files: 1,
                left_total: not_yours,
                not_yours,
                left: (0..not_yours)
                    .map(|n| Left {
                        path: format!("{name}/{n}").into(),
                        why: Why_::OtherOwner,
                    })
                    .collect(),
                ..Deleted::default()
            },
        };
        let end = CleanEnd {
            trash: Some(Emptied {
                items: vec![went("clip.mp4", true, 0), went("node_modules", false, 2)],
                info_removed: Vec::new(),
            }),
            freed: 48 * MB,
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "1 of 2 items deleted");
        assert_eq!(
            shown.body,
            [
                "node_modules couldn't be deleted completely: 2 files inside aren't yours. It stays in the Trash.",
                "48.0 MB freed."
            ]
        );
    }

    #[test]
    fn a_trash_that_changed_since_the_review_says_so() {
        let temp = TempDir::new("model-trash-changed");
        let mut model = scanned(&temp);
        model.press(Press::TrashReview);
        let (number, _) = planned(model.press(Press::Confirm));
        let changed = |name: &str| ItemDeleted {
            trash: "/home/u/.local/share/Trash".into(),
            file_name: name.into(),
            gone: false,
            deleted: Deleted {
                left: vec![Left {
                    path: name.into(),
                    why: Why_::Changed,
                }],
                left_total: 1,
                ..Deleted::default()
            },
        };
        let end = CleanEnd {
            trash: Some(Emptied {
                items: vec![changed("clip.mp4"), changed("node_modules")],
                info_removed: Vec::new(),
            }),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Your Trash changed since you reviewed it");
        assert_eq!(shown.body, ["Nothing was deleted."]);
        assert_eq!(primary(&shown), "Review again");
    }

    #[test]
    fn the_old_logs_review_shows_what_each_age_frees() {
        let temp = TempDir::new("model-logs");
        let mut model = scanned(&temp);
        model.press(Press::LogsReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Remove old system logs?");
        assert_eq!(shown.picker_label, "Remove entries older than");
        let choices: Vec<_> = shown
            .picker
            .iter()
            .map(|c| (c.label.as_str(), c.size.as_str()))
            .collect();
        assert_eq!(
            choices,
            [
                ("1 week", "200.0 MB"),
                ("2 weeks", "100.0 MB"),
                ("1 month", "none")
            ]
        );
        assert_eq!(shown.picker_current, 1, "two weeks, as on the board");
        assert_eq!(primary(&shown), "Remove 100.0 MB of logs");
        assert_eq!(shown.sections[0].rows[0].title, "Removed");
        assert_eq!(shown.sections[0].rows[0].detail, "1 file");
        model.choose_age(2);
        assert_eq!(card(&model).primary, None);
        model.choose_age(0);
        let (_, planned) = planned(model.press(Press::Confirm));
        let request = parse_request(&planned.helper.unwrap().json).unwrap();
        let tidewise_helper_protocol::Action::TrimJournal(trim) = request.action else {
            panic!("not a trim");
        };
        assert_eq!(trim.files, [journal_name(1), journal_name(2)]);
    }

    #[test]
    fn a_log_file_that_cannot_be_read_offers_no_button() {
        let temp = TempDir::new("model-logs-damaged");
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        let mut found = findings(temp.path());
        let mut journal = journal();
        journal.files.push(JournalFile {
            path: "/var/log/journal/m/bad.journal".into(),
            disk_bytes: 1,
            content: Content::Damaged { name_us: 1 },
        });
        found.journal = Ok(journal);
        model.scanned(number, found);
        model.press(Press::LogsReview);
        let shown = card(&model);
        assert_eq!(shown.title, "One old log file can't be read");
        assert_eq!(
            shown.body,
            [
                "Tidewise can't tell what it holds, so nothing can be removed until it's gone or readable."
            ]
        );
        assert!(!shown.danger);
    }

    #[test]
    fn logs_that_cannot_be_read_offer_the_command_and_nothing_else() {
        let temp = TempDir::new("model-logs-closed");
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        let mut found = findings(temp.path());
        found.journal = Err(CantRead::Permission);
        model.scanned(number, found);
        model.press(Press::LogsReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Can't read the journal's dates");
        assert_eq!(shown.commands, ["sudo usermod -aG systemd-journal $USER"]);
        assert!(!shown.danger);
    }

    #[test]
    fn nothing_to_clean_keeps_the_rows_to_look_at() {
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        model.scanned(
            number,
            Findings {
                packages: Ok(PackageScan::default()),
                caches: Ok(AppCaches::default()),
                trash: Trash::default(),
                journal: Ok(Journal::default()),
                now_us: NOW,
                home: "/home/u".into(),
            },
        );
        let shown = overview(&model);
        let (title, body) = shown.empty.unwrap();
        assert_eq!(title, "Nothing to clean right now");
        assert_eq!(
            body,
            "No old package versions to remove with keep 3, no installers of uninstalled apps, and the app caches \
             Tidewise knows are small."
        );
        assert_eq!(shown.look.last().unwrap().title, "Apps you don't need");
    }
}
