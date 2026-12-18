//! The state of the Storage screen (WBS 9.2a, decision 0023): the drives, the selected one, a scan for each drive,
//! and what the screen shows. It decides; `storage_view` words and draws; `storage_window` does the work on threads.
//! No Slint types, no clock (the glue passes the seconds), no threads.
//!
//! - **The first opening** lists the drives and scans the system disk. Choosing another drive scans it the first
//!   time. A result stays until Scan again or until the app closes. At most one scan runs per drive.
//! - **A kept result belongs to one mounting of a drive**, not only to its key: device numbers are reused. It is
//!   kept only if the key, the main mount's unique mount ID (the plain ID with the name and the total size when
//!   there is no unique one) and the file system are all the same. Otherwise it is dropped, and its scan stopped.
//! - **While Storage shows**, the glue looks at `/proc/self/mountinfo` now and then and calls `mounts_changed`; the
//!   list is read again only when the text changed. New drives appear and removed ones go. No scan starts by itself.
//! - **A drive that does not answer** is looked at again only on Scan again.
//! - **A selected drive that goes away** stays on screen as a "disconnected" card until a button is pressed.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use tidewise_core::disk_scan::Progress;
use tidewise_core::drive_scan::{DriveReport, DriveResult};
use tidewise_core::drives::{Drive, DriveKey, LeftOut};
use tidewise_core::mountinfo::MountDetails;

use crate::storage_view::{Press, StorageView};

/// Which mounting of a drive a result belongs to: the kernel's number for the main mount. A unique mount ID is never
/// reused after an unmount; a plain one can be, so with a plain one the drive's name and total size count too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountToken {
    Unique(u64),
    Plain { id: u64, name: String, total: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounting {
    pub key: DriveKey,
    pub token: MountToken,
    pub fstype: String,
}

/// What the glue makes of a drive's main mount: its mountinfo ID is the plain one, and the unique ID is given when
/// the kernel gives one.
pub fn mounting_of(_drive: &Drive, _main: &MountDetails, _unique: Option<u64>) -> Mounting {
    Mounting {
        key: DriveKey::Source(std::ffi::OsString::new()),
        token: MountToken::Unique(0),
        fstype: String::new(),
    }
}

/// A drive as listed, with the mounting its results belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedDrive {
    pub drive: Drive,
    pub mounting: Mounting,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    pub drives: Vec<ListedDrive>,
    pub left_out: Vec<LeftOut>,
}

/// What the glue is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    /// Read the list of drives. The glue does not look again at the drives named in `skip`.
    List {
        number: u64,
        skip: Vec<DriveKey>,
    },
    Scan {
        number: u64,
        drive: Box<ListedDrive>,
    },
    Stop {
        number: u64,
    },
    OpenCleanUp,
}

#[derive(Debug, Default)]
pub struct StorageModel {}

impl StorageModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The screen was shown.
    pub fn opened(&mut self) -> Vec<Work> {
        Vec::new()
    }

    /// The glue looked at `/proc/self/mountinfo`: the list is read again only when the text changed.
    pub fn mounts_changed(&mut self, _text: &[u8]) -> Vec<Work> {
        Vec::new()
    }

    /// The list asked for by `Work::List` number `number`, made from `text` (the mountinfo it read).
    pub fn listed(&mut self, _number: u64, _listed: Listed, _text: Vec<u8>) -> Vec<Work> {
        Vec::new()
    }

    /// A button.
    pub fn press(&mut self, _press: Press) -> Vec<Work> {
        Vec::new()
    }

    /// A drive button, by its place among the buttons shown.
    pub fn select(&mut self, _index: usize) -> Vec<Work> {
        Vec::new()
    }

    pub fn progress(&mut self, _number: u64, _progress: Progress, _seconds: u64) {}

    pub fn finished(&mut self, _number: u64, _result: DriveResult) -> Vec<Work> {
        Vec::new()
    }

    /// The numbers of the scans that run, to stop them when the app closes.
    pub fn running(&self) -> Vec<u64> {
        Vec::new()
    }

    pub fn view(&self) -> StorageView {
        StorageView::default()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tidewise_core::disk_scan::{Ended, MountId, Refused, Scan, Size};
    use tidewise_core::drive_groups::{DriveGroups, Group, GroupKind};
    use tidewise_core::drive_scan::MountReport;
    use tidewise_core::drives::{Role, Space};
    use tidewise_core::mountinfo::Mount;

    use super::*;
    use crate::storage_view::Colour;

    const GB: u64 = 1_000_000_000;

    fn key(n: u32) -> DriveKey {
        DriveKey::Device((8, n))
    }

    fn details(point: &str, fstype: &str, id: u64) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: PathBuf::from(point),
                fstype: fstype.to_string(),
                source: "/dev/sdx".into(),
            },
            id,
            parent_id: 0,
            device: (8, 0),
            root: PathBuf::from("/"),
        }
    }

    fn drive(n: u32, role: Role, name: &str) -> Drive {
        Drive {
            key: key(n),
            role,
            name: name.to_string(),
            usb: false,
            btrfs: false,
            unverified: false,
            device: None,
            mounts: vec![details("/", "ext4", 1)],
            space: Some(Space {
                used: 319 * GB,
                available: 159 * GB,
                reserved: 24 * GB,
            }),
            answered: true,
        }
    }

    fn with(drive: Drive, token: u64) -> ListedDrive {
        let mounting = Mounting {
            key: drive.key.clone(),
            token: MountToken::Unique(token),
            fstype: "ext4".to_string(),
        };
        ListedDrive { drive, mounting }
    }

    fn system() -> ListedDrive {
        with(drive(1, Role::System, "System disk"), 100)
    }

    fn backup() -> ListedDrive {
        with(drive(2, Role::Other, "Backup drive"), 200)
    }

    fn stick(name: &str, token: u64) -> ListedDrive {
        let mut stick = drive(5, Role::Other, name);
        stick.usb = true;
        with(stick, token)
    }

    fn listed(drives: Vec<ListedDrive>) -> Listed {
        Listed {
            drives,
            left_out: Vec::new(),
        }
    }

    fn list_number(work: &[Work]) -> u64 {
        work.iter()
            .find_map(|work| match work {
                Work::List { number, .. } => Some(*number),
                _ => None,
            })
            .expect("a list was asked for")
    }

    fn skipped(work: &[Work]) -> Vec<DriveKey> {
        work.iter()
            .find_map(|work| match work {
                Work::List { skip, .. } => Some(skip.clone()),
                _ => None,
            })
            .expect("a list was asked for")
    }

    /// The drives of the scans asked for, with their numbers.
    fn scans(work: &[Work]) -> Vec<(u64, DriveKey)> {
        work.iter()
            .filter_map(|work| match work {
                Work::Scan { number, drive } => Some((*number, drive.drive.key.clone())),
                _ => None,
            })
            .collect()
    }

    fn stops(work: &[Work]) -> Vec<u64> {
        work.iter()
            .filter_map(|work| match work {
                Work::Stop { number } => Some(*number),
                _ => None,
            })
            .collect()
    }

    /// Opens the screen and answers the first list. Returns the model and the work the list led to.
    fn opened_with(drives: Vec<ListedDrive>) -> (StorageModel, Vec<Work>) {
        let mut model = StorageModel::new();
        let number = list_number(&model.opened());
        let work = model.listed(number, listed(drives), b"mounts 1".to_vec());
        (model, work)
    }

    /// A model with the system disk scanned and finished, and a backup drive beside it.
    fn two_drives_done() -> StorageModel {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        let (number, _) = scans(&work)[0].clone();
        model.finished(number, DriveResult::Done(report(false, false)));
        model
    }

    fn report(stopped: bool, partial: bool) -> DriveReport {
        DriveReport {
            groups: DriveGroups {
                groups: vec![Group {
                    kind: GroupKind::YourFiles,
                    bytes: 182 * GB,
                    at_least: partial,
                }],
                counted: 182 * GB,
                not_counted: Some(42 * GB),
                counted_over_used: None,
                partial,
            },
            mounts: Vec::new(),
            same: Vec::new(),
            stopped,
        }
    }

    fn names(model: &StorageModel) -> Vec<String> {
        model.view().drives.iter().map(|d| d.name.clone()).collect()
    }

    fn selected(model: &StorageModel) -> Vec<String> {
        model
            .view()
            .drives
            .iter()
            .filter(|d| d.selected)
            .map(|d| d.name.clone())
            .collect()
    }

    // ---- which mounting a result belongs to ----

    #[test]
    fn a_mounting_is_the_key_the_unique_mount_id_and_the_file_system() {
        let a = drive(5, Role::Other, "Stick A");
        let main = details("/run/media/me/A", "vfat", 77);
        let unique = mounting_of(&a, &main, Some(9_001));
        assert_eq!(unique.token, MountToken::Unique(9_001));
        assert_eq!(unique.fstype, "vfat");
        // The plain ID, the name and the size do not matter when there is a unique ID.
        let mut renamed = a.clone();
        renamed.name = "Other name".to_string();
        let other_plain = details("/run/media/me/A", "vfat", 78);
        assert_eq!(mounting_of(&renamed, &other_plain, Some(9_001)), unique);
        assert_ne!(mounting_of(&a, &main, Some(9_002)), unique);
        let mut other_key = a.clone();
        other_key.key = key(6);
        assert_ne!(mounting_of(&other_key, &main, Some(9_001)), unique);
        assert_ne!(
            mounting_of(&a, &details("/run/media/me/A", "ext4", 77), Some(9_001)),
            unique
        );
    }

    #[test]
    fn without_a_unique_id_the_plain_id_the_name_and_the_total_size_count() {
        let a = drive(5, Role::Other, "Stick A");
        let main = details("/run/media/me/A", "vfat", 77);
        let plain = mounting_of(&a, &main, None);
        assert_eq!(plain, mounting_of(&a.clone(), &main, None));
        let mut renamed = a.clone();
        renamed.name = "Stick B".to_string();
        assert_ne!(mounting_of(&renamed, &main, None), plain);
        let mut bigger = a.clone();
        bigger.space = Some(Space {
            used: 1,
            available: 1,
            reserved: 1,
        });
        assert_ne!(mounting_of(&bigger, &main, None), plain);
        assert_ne!(
            mounting_of(&a, &details("/run/media/me/A", "vfat", 78), None),
            plain
        );
    }

    // ---- opening and scanning ----

    #[test]
    fn the_first_opening_lists_the_drives_and_then_scans_the_system_disk() {
        let mut model = StorageModel::new();
        let work = model.opened();
        assert!(skipped(&work).is_empty());
        assert!(model.view().loading);
        let work = model.listed(list_number(&work), listed(vec![system(), backup()]), vec![]);
        assert_eq!(scans(&work).len(), 1);
        assert_eq!(scans(&work)[0].1, key(1));
        let view = model.view();
        assert!(!view.loading);
        assert_eq!(names(&model), ["System disk", "Backup drive"]);
        assert_eq!(selected(&model), ["System disk"]);
        let panel = view.panel.expect("a panel");
        assert_eq!(panel.button, Some((Press::Stop, "Stop".to_string(), true)));
        assert_eq!(panel.available, "159 GB");
        assert_eq!(panel.of_total, "available of 502 GB");
        assert_eq!(panel.bar.parts[0].colour, Colour::StillLooking);
    }

    #[test]
    fn without_a_system_disk_the_first_drive_is_scanned() {
        let (model, work) = opened_with(vec![backup()]);
        assert_eq!(scans(&work)[0].1, key(2));
        assert_eq!(selected(&model), ["Backup drive"]);
    }

    #[test]
    fn a_drive_that_does_not_answer_is_selected_but_not_scanned() {
        let mut stuck = system();
        stuck.drive.answered = false;
        stuck.drive.space = None;
        let (model, work) = opened_with(vec![stuck]);
        assert!(scans(&work).is_empty());
        let view = model.view();
        assert_eq!(view.drives[0].detail, "Not answering");
        assert!(view.panel.is_none());
        assert_eq!(view.cards[0].title, "System disk isn't answering");
        assert_eq!(
            view.cards[0].body[0],
            "This drive didn't answer within 2 seconds. Nothing was changed. Check it is plugged in, \
             then press Scan again."
        );
        assert_eq!(
            view.cards[0].primary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
    }

    #[test]
    fn no_drives_says_so() {
        let (model, work) = opened_with(vec![]);
        assert!(scans(&work).is_empty());
        let view = model.view();
        assert!(view.drives.is_empty());
        assert_eq!(view.cards[0].title, "Tidewise found no drives to show");
        assert_eq!(
            view.cards[0].primary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
    }

    #[test]
    fn an_ntfs_drive_through_fuse_is_shown_but_never_scanned() {
        let mut ntfs = backup();
        ntfs.drive.unverified = true;
        let (mut model, _) = opened_with(vec![system(), ntfs]);
        let work = model.select(1);
        assert!(scans(&work).is_empty());
        let panel = model.view().panel.expect("a panel");
        assert_eq!(
            panel.notice,
            "Tidewise doesn't measure folders on this kind of drive yet."
        );
        assert!(model.view().rows.is_empty());
    }

    #[test]
    fn choosing_another_drive_scans_it_the_first_time_only() {
        let mut model = two_drives_done();
        let work = model.select(1);
        let (number, scanned) = scans(&work)[0].clone();
        assert_eq!(scanned, key(2));
        assert_eq!(selected(&model), ["Backup drive"]);
        // Again while it scans: nothing new.
        assert!(scans(&model.select(1)).is_empty());
        model.finished(number, DriveResult::Done(report(false, false)));
        // Away and back: the result stays.
        assert!(scans(&model.select(0)).is_empty());
        assert!(scans(&model.select(1)).is_empty());
        assert!(!model.view().rows.is_empty());
    }

    #[test]
    fn at_most_one_scan_runs_per_drive_and_scan_again_is_not_offered_while_one_runs() {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        let first = scans(&work)[0].0;
        assert_eq!(model.running(), [first]);
        assert!(model.press(Press::ScanAgain).is_empty());
        // Scans of different drives may run together.
        let second = scans(&model.select(1))[0].0;
        let mut running = model.running();
        running.sort_unstable();
        assert_eq!(running, [first, second]);
        // A finished scan is no longer running.
        model.finished(first, DriveResult::Done(report(false, false)));
        assert_eq!(model.running(), [second]);
    }

    #[test]
    fn the_progress_shows_items_and_seconds_and_a_usb_drive_says_to_stop_before_ejecting() {
        let (mut model, work) = opened_with(vec![system(), stick("USB stick", 500)]);
        let first = scans(&work)[0].0;
        model.progress(
            first,
            Progress {
                entries: 1_204_310,
                bytes: 96 * GB,
            },
            18,
        );
        let panel = model.view().panel.expect("a panel");
        assert_eq!(panel.progress, "1,204,310 items looked at \u{b7} 18 s");
        assert_eq!(
            panel.scan_notes,
            ["You can use the rest of Tidewise meanwhile. Nothing is changed by looking."]
        );
        let colours: Vec<Colour> = panel.bar.parts.iter().map(|p| p.colour).collect();
        assert_eq!(colours[..2], [Colour::CountedSoFar, Colour::StillLooking]);
        model.select(1);
        let panel = model.view().panel.expect("a panel");
        assert_eq!(panel.scan_notes.len(), 2);
        assert_eq!(
            panel.scan_notes[1],
            "Stop the scan before you eject this drive."
        );
    }

    #[test]
    fn a_result_arriving_for_an_old_scan_is_ignored() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        model.progress(
            number + 50,
            Progress {
                entries: 9,
                bytes: 9,
            },
            9,
        );
        assert!(model.finished(number + 50, DriveResult::Gone).is_empty());
        let panel = model.view().panel.expect("a panel");
        assert_eq!(panel.progress, "0 items looked at \u{b7} 0 s");
    }

    // ---- results ----

    #[test]
    fn a_finished_scan_shows_the_bar_and_the_rows() {
        let model = two_drives_done();
        let view = model.view();
        let panel = view.panel.expect("a panel");
        assert_eq!(
            panel.button,
            Some((Press::ScanAgain, "Scan again".to_string(), true))
        );
        assert_eq!(panel.notice, "");
        assert!(
            panel
                .bar
                .words
                .starts_with("502 GB in all: Your files 182 GB")
        );
        assert_eq!(view.rows[0].title, "Your files");
        assert_eq!(
            view.rows.last().map(|row| row.title.as_str()),
            Some("Not counted")
        );
        assert_eq!(panel.note, "");
    }

    #[test]
    fn stop_asks_the_scan_to_stop_and_waits_for_its_result() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        assert_eq!(model.press(Press::Stop), [Work::Stop { number }]);
        let panel = model.view().panel.expect("a panel");
        assert_eq!(
            panel.button,
            Some((Press::Stop, "Stopping\u{2026}".to_string(), false))
        );
        // Pressed twice: asked once.
        assert!(model.press(Press::Stop).is_empty());
        model.finished(number, DriveResult::Done(report(true, true)));
        let view = model.view();
        let panel = view.panel.expect("a panel");
        assert_eq!(
            panel.notice,
            "You stopped the scan. Sizes that say \u{201c}at least\u{201d} are only part of the total. \
             Nothing was changed."
        );
        assert_eq!(
            panel.button,
            Some((Press::ScanAgain, "Scan again".to_string(), true))
        );
        // Only what was not finished says "at least", and Not counted has no figure.
        assert_eq!(view.rows.last().map(|row| row.size.as_str()), Some(""));
        assert!(view.cards.is_empty());
    }

    #[test]
    fn a_read_error_shows_a_card_above_the_partial_result() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        let mut found = report(false, true);
        found.mounts.push(MountReport {
            mount: details("/", "ext4", 1),
            scan: Ok(scan_with_errors(3)),
            gone: false,
        });
        model.finished(number, DriveResult::Done(found));
        let view = model.view();
        assert_eq!(view.cards[0].title, "Tidewise couldn't read this drive");
        assert!(view.panel.is_some());
        assert_eq!(
            view.cards[0].primary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
        assert_eq!(
            view.cards[0].link,
            Some((Press::Technical, "Show technical details".to_string()))
        );
    }

    fn scan_with_errors(io_errors: u64) -> Scan {
        Scan {
            mount_id: MountId::Unique(1),
            folders: Vec::new(),
            watched: Vec::new(),
            counted: Size::default(),
            looked: 10,
            ended: Ended::Whole,
            other_mounts: 0,
            skipped: 0,
            changed: 0,
            vanished_folders: 0,
            vanished_files: 0,
            io_errors,
            other_errors: 0,
            unreadable: 0,
            unreadable_list: Vec::new(),
        }
    }

    #[test]
    fn a_scan_that_failed_replaces_the_result_with_a_card() {
        let (mut model, work) = opened_with(vec![system()]);
        model.finished(scans(&work)[0].0, DriveResult::Failed);
        let view = model.view();
        assert!(view.panel.is_none());
        assert_eq!(view.cards[0].title, "Tidewise couldn't read this drive");
        assert!(
            view.cards[0].body[0]
                .starts_with("The drive reported an error while it was being read.")
        );
    }

    #[test]
    fn a_refused_mount_that_is_only_permission_is_not_a_read_error() {
        let (mut model, work) = opened_with(vec![system()]);
        let mut found = report(false, false);
        found.mounts.push(MountReport {
            mount: details("/.snapshots", "btrfs", 3),
            scan: Err(Refused::Unreadable(std::io::ErrorKind::PermissionDenied)),
            gone: false,
        });
        model.finished(scans(&work)[0].0, DriveResult::Done(found));
        assert!(model.view().cards.is_empty());
    }

    // ---- a drive that is gone ----

    #[test]
    fn a_drive_that_went_away_in_a_scan_says_so_and_offers_the_system_disk_when_there_is_one() {
        let mut model = two_drives_done();
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Gone);
        let view = model.view();
        assert!(view.panel.is_none());
        assert_eq!(view.cards[0].title, "Backup drive was disconnected");
        assert_eq!(
            view.cards[0].body[0],
            "The scan didn't finish, so its sizes were thrown away. Tidewise only read from the drive. \
             Plug it in, open it in your file manager, then scan again."
        );
        assert_eq!(
            view.cards[0].primary,
            Some((Press::ShowSystemDisk, "Show the system disk".to_string()))
        );
        assert_eq!(
            view.cards[0].secondary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
        // The button does what it says, and the system disk's result is still there.
        assert!(scans(&model.press(Press::ShowSystemDisk)).is_empty());
        assert_eq!(selected(&model), ["System disk"]);
    }

    #[test]
    fn with_no_system_disk_the_gone_card_only_offers_scan_again() {
        let (mut model, work) = opened_with(vec![backup()]);
        model.finished(scans(&work)[0].0, DriveResult::Gone);
        let card = &model.view().cards[0];
        assert_eq!(
            card.primary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
        assert_eq!(card.secondary, None);
        // The system disk itself is not offered on its own card either.
        let (mut model, work) = opened_with(vec![system()]);
        model.finished(scans(&work)[0].0, DriveResult::Gone);
        assert_eq!(
            model.view().cards[0].primary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
    }

    #[test]
    fn the_selected_drive_that_vanishes_during_a_scan_stays_as_a_card_and_nothing_jumps() {
        let mut model = two_drives_done();
        let number = scans(&model.select(1))[0].0;
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        assert_eq!(stops(&work), [number]);
        assert!(scans(&work).is_empty());
        let view = model.view();
        assert_eq!(names(&model), ["System disk"]);
        assert!(selected(&model).is_empty());
        assert!(view.panel.is_none());
        assert_eq!(view.cards[0].title, "Backup drive was disconnected");
        assert!(view.cards[0].body[0].starts_with("The scan didn't finish"));
        // A result arriving later for that scan changes nothing.
        model.finished(number, DriveResult::Done(report(true, true)));
        assert_eq!(model.view().cards[0].title, "Backup drive was disconnected");
        // Only a button moves on.
        assert!(scans(&model.press(Press::ShowSystemDisk)).is_empty());
        assert_eq!(selected(&model), ["System disk"]);
        assert!(model.view().cards.is_empty());
    }

    #[test]
    fn a_selected_drive_that_vanishes_after_its_scan_says_its_sizes_were_thrown_away() {
        let mut model = two_drives_done();
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Done(report(false, false)));
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        let card = &model.view().cards[0];
        assert_eq!(card.title, "Backup drive was disconnected");
        assert!(card.body[0].starts_with("Its sizes were thrown away."));
    }

    #[test]
    fn a_drive_that_is_not_selected_just_goes() {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        let first = scans(&work)[0].0;
        let second = scans(&model.select(1))[0].0;
        model.select(0);
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        assert_eq!(stops(&work), [second]);
        assert_eq!(names(&model), ["System disk"]);
        assert!(model.view().cards.is_empty());
        assert_eq!(model.running(), [first]);
    }

    #[test]
    fn scan_again_on_a_disconnected_drive_that_came_back_selects_and_scans_it() {
        let mut model = two_drives_done();
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Gone);
        let work = model.press(Press::ScanAgain);
        // Plugged in again: same key, another mounting.
        let work = model.listed(
            list_number(&work),
            listed(vec![
                system(),
                with(drive(2, Role::Other, "Backup drive"), 299),
            ]),
            b"mounts 3".to_vec(),
        );
        assert_eq!(scans(&work)[0].1, key(2));
        assert_eq!(selected(&model), ["Backup drive"]);
        assert!(model.view().cards.is_empty());
    }

    #[test]
    fn scan_again_on_a_disconnected_drive_that_is_still_away_stays_on_the_card() {
        let mut model = two_drives_done();
        let number = scans(&model.select(1))[0].0;
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        let _ = number;
        let work = model.press(Press::ScanAgain);
        let work = model.listed(
            list_number(&work),
            listed(vec![system()]),
            b"mounts 2".to_vec(),
        );
        assert!(scans(&work).is_empty());
        assert_eq!(model.view().cards[0].title, "Backup drive was disconnected");
    }

    #[test]
    fn a_result_belongs_to_one_mounting_when_a_device_number_is_reused() {
        // Stick A is scanned; it is removed and stick B gets the same device number.
        let (mut model, work) = opened_with(vec![system(), stick("Stick A", 500)]);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(false, false)));
        let number = scans(&model.select(1))[0].0;
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(
            again,
            listed(vec![system(), stick("Stick B", 900)]),
            b"mounts 2".to_vec(),
        );
        assert_eq!(stops(&work), [number]);
        assert!(scans(&work).is_empty());
        assert_eq!(names(&model), ["System disk", "Stick B"]);
        assert!(selected(&model).is_empty());
        assert_eq!(model.view().cards[0].title, "Stick A was disconnected");
        // Stick B has no result of A's: choosing it scans it.
        let work = model.select(1);
        assert_eq!(scans(&work)[0].1, key(5));
        assert!(model.view().rows.is_empty());
    }

    #[test]
    fn a_kept_result_of_a_drive_that_is_not_selected_is_dropped_when_its_mounting_changes() {
        let (mut model, work) = opened_with(vec![system(), stick("Stick A", 500)]);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(false, false)));
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Done(report(false, false)));
        model.select(0);
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(
            again,
            listed(vec![system(), stick("Stick B", 900)]),
            b"mounts 2".to_vec(),
        );
        assert!(stops(&work).is_empty());
        assert!(model.view().cards.is_empty());
        let work = model.select(1);
        assert_eq!(scans(&work).len(), 1);
    }

    #[test]
    fn the_same_mounting_keeps_its_result_through_a_new_list() {
        let mut model = two_drives_done();
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(
            again,
            listed(vec![system(), backup()]),
            b"mounts 2".to_vec(),
        );
        assert!(scans(&work).is_empty());
        assert!(stops(&work).is_empty());
        assert!(!model.view().rows.is_empty());
    }

    // ---- reading the list again ----

    #[test]
    fn the_list_is_read_again_only_when_the_mountinfo_text_changed() {
        let (mut model, _) = opened_with(vec![system()]);
        assert!(model.mounts_changed(b"mounts 1").is_empty());
        let work = model.mounts_changed(b"mounts 2");
        assert_eq!(work.len(), 1);
        let number = list_number(&work);
        // Changed again while that list is being read: one more list afterwards, not at once.
        assert!(model.mounts_changed(b"mounts 3").is_empty());
        let work = model.listed(number, listed(vec![system()]), b"mounts 2".to_vec());
        let next = list_number(&work);
        assert_ne!(next, number);
        // The list that was made from the newest text ends it.
        let work = model.listed(next, listed(vec![system()]), b"mounts 3".to_vec());
        assert!(work.is_empty());
        assert!(model.mounts_changed(b"mounts 3").is_empty());
    }

    #[test]
    fn new_drives_appear_and_no_scan_starts_by_itself() {
        let (mut model, _) = opened_with(vec![system()]);
        let number = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(
            number,
            listed(vec![system(), stick("USB stick", 500)]),
            b"mounts 2".to_vec(),
        );
        assert!(scans(&work).is_empty());
        assert_eq!(names(&model), ["System disk", "USB stick"]);
        assert_eq!(selected(&model), ["System disk"]);
        assert!(model.view().drives[1].usb);
    }

    #[test]
    fn opening_again_reads_the_list_again_without_looking_at_a_drive_that_did_not_answer() {
        let mut stuck = backup();
        stuck.drive.answered = false;
        stuck.drive.space = None;
        let (mut model, _) = opened_with(vec![system(), stuck.clone()]);
        let work = model.opened();
        assert_eq!(skipped(&work), [key(2)]);
        // A change of the mounts does not look at it either.
        let number = list_number(&work);
        model.listed(
            number,
            listed(vec![system(), stuck.clone()]),
            b"mounts 1".to_vec(),
        );
        let work = model.mounts_changed(b"mounts 2");
        assert_eq!(skipped(&work), [key(2)]);
        // Only Scan again does.
        let number = list_number(&work);
        model.listed(number, listed(vec![system(), stuck]), b"mounts 2".to_vec());
        let work = model.press(Press::ScanAgain);
        assert!(skipped(&work).is_empty());
    }

    #[test]
    fn opening_while_a_list_is_being_read_asks_for_no_second_one() {
        let mut model = StorageModel::new();
        let work = model.opened();
        assert_eq!(work.len(), 1);
        assert!(model.opened().is_empty());
        model.listed(list_number(&work), listed(vec![system()]), vec![]);
    }

    // ---- Scan again ----

    #[test]
    fn scan_again_reads_the_list_again_and_scans_the_selected_drive_anew() {
        let mut model = two_drives_done();
        let work = model.press(Press::ScanAgain);
        assert!(skipped(&work).is_empty());
        // Pressed again while the list is being read: still one list, one scan.
        assert!(model.press(Press::ScanAgain).is_empty());
        let work = model.listed(
            list_number(&work),
            listed(vec![system(), backup()]),
            b"mounts 2".to_vec(),
        );
        assert_eq!(scans(&work).len(), 1);
        assert_eq!(scans(&work)[0].1, key(1));
        assert!(model.view().rows.is_empty());
        assert!(model.view().panel.is_some());
    }

    #[test]
    fn scan_again_on_a_drive_that_still_does_not_answer_scans_nothing() {
        let mut model = two_drives_done();
        model.select(1);
        let work = model.press(Press::ScanAgain);
        let mut stuck = backup();
        stuck.drive.answered = false;
        stuck.drive.space = None;
        let work = model.listed(list_number(&work), listed(vec![system(), stuck]), vec![]);
        assert!(scans(&work).is_empty());
        assert_eq!(model.view().cards[0].title, "Backup drive isn't answering");
    }

    // ---- notes, Why? and the rest ----

    #[test]
    fn the_btrfs_note_shows_on_btrfs_drives_only() {
        let mut btrfs = backup();
        btrfs.drive.btrfs = true;
        let (mut model, work) = opened_with(vec![system(), btrfs]);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(false, false)));
        assert_eq!(model.view().panel.expect("a panel").note, "");
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Done(report(false, false)));
        assert!(
            model
                .view()
                .panel
                .expect("a panel")
                .note
                .starts_with("On this drive, copies and snapshots can share space.")
        );
    }

    #[test]
    fn why_opens_a_card_and_close_and_choosing_a_drive_close_it() {
        let mut model = two_drives_done();
        model.press(Press::Why);
        let overlay = model.view().overlay.expect("the Why? card");
        assert_eq!(overlay.title, "42 GB isn't counted");
        model.press(Press::Close);
        assert!(model.view().overlay.is_none());
        model.press(Press::Why);
        model.select(1);
        assert!(model.view().overlay.is_none());
    }

    #[test]
    fn why_after_a_stopped_scan_uses_the_cut_words() {
        let (mut model, work) = opened_with(vec![system()]);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(true, true)));
        model.press(Press::Why);
        let overlay = model.view().overlay.expect("the Why? card");
        assert_eq!(overlay.title, "Not counted");
        assert!(overlay.body[0].starts_with("Tidewise didn't look at everything"));
    }

    #[test]
    fn dont_see_a_drive_opens_its_card_and_close_closes_it() {
        let mut model = two_drives_done();
        model.press(Press::DontSee);
        let overlay = model.view().overlay.expect("the card");
        assert_eq!(overlay.title, "A drive is plugged in but not in the list");
        assert_eq!(
            overlay.body,
            [
                "Not seeing a drive? Open it once in your file manager, then press Scan again. Phones \
                 can't be shown yet."
            ]
        );
        assert_eq!(overlay.primary, Some((Press::Close, "Close".to_string())));
        model.press(Press::Close);
        assert!(model.view().overlay.is_none());
    }

    #[test]
    fn technical_details_open_and_close() {
        let mut model = two_drives_done();
        let view = model.view();
        assert_eq!(view.technical_link, "Show technical details");
        assert!(view.technical.is_empty());
        model.press(Press::Technical);
        let view = model.view();
        assert_eq!(view.technical_link, "Hide technical details");
        assert!(!view.technical.is_empty());
        model.press(Press::Technical);
        assert!(model.view().technical.is_empty());
    }

    #[test]
    fn open_clean_up_asks_the_glue_to_go_there() {
        let mut model = two_drives_done();
        assert_eq!(model.press(Press::OpenCleanUp), [Work::OpenCleanUp]);
    }
}
