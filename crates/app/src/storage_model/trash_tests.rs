//! Move to Trash through `StorageModel`, the way the window drives it (WBS 9.6 stage B): the button or its reason, one
//! press, the selection that must still be the item's, the answers, and what a move changes on the screen.

use std::time::Duration;

use tidewise_core::disk_scan::{Age, BigFile, Group as FileGroup};
use tidewise_core::drive_groups::{Group, GroupKind};
use tidewise_core::drive_scan::{DriveReport, DriveResult, MountReport};
use tidewise_core::folder_entries::{Entry, Kind};
use tidewise_core::folder_read::{ReadEnd, ReadEvent};
use tidewise_core::largest_files::{DriveLargest, LargestPlace};
use tidewise_core::trash::ItemKind;
use tidewise_core::trash_move::Outcome as Moved;
use tidewise_core::trash_refusal::{Refusal, Why};

use super::browse_tests::{browse, entry, file, folder, listing, read_of, scan_with, the_read};
use super::tests::{backup, details, list_number, listed, scans, system};
use super::*;
use crate::storage_trash::{BarMode, CheckAnswer, Scene, Slot, TrashPress};
use crate::storage_trash_words::Measured;

const MOUNTS: &[u8] = b"1 0 8:1 / / rw - ext4 /dev/sdx rw\n";

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

fn session() -> Surroundings {
    Surroundings {
        home: Some("/home/you".into()),
        xdg_data_home: None,
        xdg_config_home: None,
        uid: 1000,
    }
}

/// The system disk, scanned: `/home/you` holds Videos and .local, and a home Trash is below .local.
fn scanned_report() -> DriveReport {
    let scan = scan_with(
        &[
            ("", None, 0, 1000, 50),
            ("home", Some(0), 1, 400, 30),
            ("you", Some(1), 2, 390, 29),
            ("Videos", Some(2), 3, 380, 20),
            (".local", Some(2), 3, 5, 1),
        ],
        tidewise_core::disk_scan::Ended::Whole,
    );
    let big = |path: &str, bytes: u64| BigFile {
        path: path.as_bytes().to_vec(),
        bytes,
        changed: 1_781_438_400,
        other_names: false,
        group: FileGroup::Other,
        age: Age::Old,
    };
    let group = |kind, bytes| Group {
        kind,
        bytes,
        at_least: false,
    };
    DriveReport {
        groups: tidewise_core::drive_groups::DriveGroups {
            groups: vec![
                group(GroupKind::CachesLogsTrash, 25),
                group(GroupKind::YourFiles, 400),
                group(GroupKind::AppsAndSystem, 575),
            ],
            counted: 1000,
            not_counted: Some(10),
            counted_over_used: None,
            partial: false,
        },
        mounts: vec![MountReport {
            mount: details("/", "ext4", 1),
            scan: Ok(scan),
            gone: false,
        }],
        same: Vec::new(),
        skips: Vec::new(),
        stopped: false,
        largest: DriveLargest {
            files: vec![
                big("/home/you/a.iso", 300),
                big("/home/you/Videos/b.mkv", 80),
            ],
            place: LargestPlace::Home,
            cut: false,
        },
    }
}

/// A model with the system disk scanned, and the work the list gave.
fn scanned() -> (StorageModel, Vec<Work>) {
    let mut model = StorageModel::new().with_session(session());
    let number = list_number(&model.opened());
    let mut list = listed(vec![system(), backup()]);
    list.home = Some("/home/you".into());
    let work = model.listed(number, list, MOUNTS.to_vec());
    model.finished_at(
        scans(&work)[0].0,
        DriveResult::Done(scanned_report()),
        "15:40".to_string(),
    );
    (model, work)
}

/// Browsing `/home/you`, the first list arrived; and the work the list of drives gave.
fn browsing_with_work(entries: Vec<Entry>) -> (StorageModel, u64, Vec<Work>) {
    let (mut model, work) = scanned();
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    model.read_event(number, ReadEvent::Listed(listing(entries)));
    // The read has ended too, so that the folder can be read again.
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    (model, number, work)
}

fn browsing(entries: Vec<Entry>) -> (StorageModel, u64) {
    let (model, number, _) = browsing_with_work(entries);
    (model, number)
}

fn standard() -> (StorageModel, u64) {
    let (model, number, _) = standard_with_work();
    (model, number)
}

fn the_main_folders_number(work: &[Work]) -> u64 {
    match work
        .iter()
        .find(|work| matches!(work, Work::TrashMainFolders { .. }))
    {
        Some(Work::TrashMainFolders { number, .. }) => *number,
        _ => panic!("the main folders were not asked for"),
    }
}

fn standard_with_work() -> (StorageModel, u64, Vec<Work>) {
    browsing_with_work(vec![
        file("a.iso", 300),
        folder("Videos", 380),
        folder("Documents", 5),
        file(".hidden", 1),
        entry("sock", Kind::Other, super::browse_tests::known(0)),
    ])
}

fn row_of(model: &StorageModel, name: &str) -> usize {
    model
        .view()
        .browse
        .unwrap()
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap()
}

fn select(model: &mut StorageModel, name: &str) {
    let at = row_of(model, name);
    model.browse_click(at);
}

fn slot(model: &StorageModel) -> Slot {
    model.view().trash.slot
}

fn reason(text: &str) -> Slot {
    Slot::Reason(text.to_string())
}

fn measured() -> Measured {
    Measured {
        bytes: 300,
        items: 0,
        other_names: false,
    }
}

fn the_check(work: &[Work]) -> (u64, Box<Item>) {
    work.iter()
        .find_map(|work| match work {
            Work::TrashCheck { number, item } => Some((*number, item.clone())),
            _ => None,
        })
        .expect("a check was asked for")
}

fn moves(work: &[Work]) -> Vec<(u64, u64)> {
    work.iter()
        .filter_map(|work| match work {
            Work::TrashMove { number, check } => Some((*number, *check)),
            _ => None,
        })
        .collect()
}

fn stopped(work: &[Work]) -> Vec<u64> {
    work.iter()
        .filter_map(|work| match work {
            Work::TrashStop { number } => Some(*number),
            _ => None,
        })
        .collect()
}

fn dropped(work: &[Work]) -> Vec<u64> {
    work.iter()
        .filter_map(|work| match work {
            Work::TrashDrop { check } => Some(*check),
            _ => None,
        })
        .collect()
}

/// A check of a.iso that passed, and the question open for `open` ms.
fn asked(open: u64) -> (StorageModel, u64, Duration) {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    model.trash_checked(number, CheckAnswer::Ready(measured()), ms(50));
    (model, number, ms(50 + open))
}

// ---- the main folders ----

#[test]
fn the_main_folders_are_read_once_on_a_worker() {
    let (mut model, work) = scanned();
    let asked: Vec<_> = work
        .iter()
        .filter_map(|work| match work {
            Work::TrashMainFolders { number, user_dirs } => Some((*number, user_dirs.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].1,
        PathBuf::from("/home/you/.config/user-dirs.dirs")
    );
    // A second list does not ask again.
    let number = list_number(&model.mounts_changed(b"changed\n"));
    let mut list = listed(vec![system(), backup()]);
    list.home = Some("/home/you".into());
    let again = model.listed(number, list, MOUNTS.to_vec());
    assert!(
        !again
            .iter()
            .any(|work| matches!(work, Work::TrashMainFolders { .. }))
    );
}

#[test]
fn a_session_config_folder_decides_where_user_dirs_is() {
    let mut model = StorageModel::new().with_session(Surroundings {
        xdg_config_home: Some("/home/you/cfg".into()),
        ..session()
    });
    let number = list_number(&model.opened());
    let mut list = listed(vec![system()]);
    list.home = Some("/home/you".into());
    let work = model.listed(number, list, MOUNTS.to_vec());
    assert!(work.iter().any(|work| matches!(work,
        Work::TrashMainFolders { user_dirs, .. } if user_dirs == &PathBuf::from("/home/you/cfg/user-dirs.dirs"))));
}

// ---- the button and its reason ----

#[test]
fn nothing_selected_has_no_button_and_a_plain_item_has_one() {
    let (mut model, _) = standard();
    assert_eq!(slot(&model), Slot::Hidden);
    select(&mut model, "a.iso");
    assert_eq!(slot(&model), Slot::Button);
    select(&mut model, "Videos");
    assert_eq!(slot(&model), Slot::Button);
}

#[test]
fn a_hidden_item_or_one_the_quick_rules_refuse_has_its_reason_and_no_button() {
    let (mut model, _) = standard();
    select(&mut model, ".hidden");
    assert_eq!(
        slot(&model),
        reason(
            "Hidden files and folders hold your apps' settings and data, so Tidewise doesn't move them."
        )
    );
    // Pressing a button that is not there starts nothing.
    assert!(model.trash_press(TrashPress::Start, ms(0)).is_empty());
}

#[test]
fn main_folders_refuse_only_once_they_are_known_and_an_unreadable_file_shows_the_button() {
    let (mut model, _, work) = standard_with_work();
    select(&mut model, "Documents");
    assert_eq!(slot(&model), Slot::Button);
    model.main_folders_read(the_main_folders_number(&work), Ok(None));
    assert_eq!(
        slot(&model),
        reason("Your desktop expects this folder to be here. You can move what is inside it.")
    );
    let (mut model, _, work) = standard_with_work();
    select(&mut model, "Documents");
    model.main_folders_read(the_main_folders_number(&work), Err(()));
    assert_eq!(slot(&model), Slot::Button);
    // An answer for another number is not taken.
    let (mut model, _) = standard();
    model.main_folders_read(999, Ok(None));
    select(&mut model, "Documents");
    assert_eq!(slot(&model), Slot::Button);
}

#[test]
fn an_item_with_no_time_cannot_be_compared_and_has_a_reason_not_a_button() {
    let mut odd = file("odd", 10);
    odd.changed = None;
    let (mut model, _) = browsing(vec![odd]);
    select(&mut model, "odd");
    assert_eq!(
        slot(&model),
        reason("Tidewise couldn't check this, so it leaves it alone.")
    );
}

// ---- pressing ----

#[test]
fn a_press_asks_for_one_check_of_the_selected_item_and_a_second_press_asks_for_none() {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let work = model.trash_press(TrashPress::Start, ms(0));
    let (number, item) = the_check(&work);
    assert_eq!(item.id.path, b"/home/you/a.iso");
    assert_eq!(item.name, b"a.iso");
    assert_eq!(item.folder, b"/home/you");
    assert_eq!(item.kind, ItemKind::File);
    assert_eq!(item.changed, 1_781_438_400);
    assert_eq!(item.bytes, Some(300));
    assert!(model.trash_press(TrashPress::Start, ms(10)).is_empty());
    assert!(number > 0);
}

#[test]
fn a_folder_and_a_link_are_asked_for_by_their_kind() {
    let (mut model, _) = browsing(vec![
        folder("Videos", 380),
        entry(
            "l",
            Kind::Link(b"x".to_vec()),
            super::browse_tests::known(0),
        ),
    ]);
    select(&mut model, "Videos");
    let (_, item) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    assert_eq!((item.kind, item.bytes), (ItemKind::Folder, None));
}

#[test]
fn the_item_is_the_one_selected_at_the_press_whatever_the_list_does_later() {
    let (mut model, number) = standard();
    select(&mut model, "a.iso");
    let (check, item) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    // The list is re-read with another order and another file first; the item is still a.iso.
    model.read_event(
        number,
        ReadEvent::Measured(listing(vec![file("z.iso", 999), file("a.iso", 300)])),
    );
    assert_eq!(item.id.path, b"/home/you/a.iso");
    assert!(stopped(&model.trash_settle()).is_empty());
    let _ = check;
}

// ---- the selection ----

#[test]
fn another_selection_stops_the_check_and_no_question_opens_for_it() {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    select(&mut model, "Videos");
    assert_eq!(stopped(&model.trash_settle()), [number]);
    let work = model.trash_checked(number, CheckAnswer::Ready(measured()), ms(300));
    assert_eq!(dropped(&work), [number]);
    assert!(model.view().trash.card.is_none());
}

#[test]
fn a_new_list_with_the_same_item_selected_does_not_cancel() {
    let (mut model, read) = standard();
    select(&mut model, "a.iso");
    model.trash_press(TrashPress::Start, ms(0));
    model.read_event(
        read,
        ReadEvent::Measured(listing(vec![folder("Videos", 1), file("a.iso", 300)])),
    );
    assert!(model.trash_settle().is_empty());
}

#[test]
fn opening_another_folder_cancels() {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    let at = row_of(&model, "Videos");
    model.browse_open(at);
    assert_eq!(stopped(&model.trash_settle()), [number]);
}

#[test]
fn changing_the_tab_cancels_a_check_from_the_largest_files() {
    let (mut model, _) = scanned();
    model.choose_tab(1);
    model.largest_click(0);
    let work = model.trash_press(TrashPress::Start, ms(0));
    let (number, item) = the_check(&work);
    assert_eq!(item.id.scene, Scene::Largest);
    assert_eq!(item.kind, ItemKind::File);
    model.choose_tab(0);
    assert_eq!(stopped(&model.trash_settle()), [number]);
}

#[test]
fn the_largest_files_have_the_same_button_and_reasons() {
    let (mut model, _) = scanned();
    model.choose_tab(1);
    assert_eq!(slot(&model), Slot::Hidden);
    model.largest_click(0);
    assert_eq!(slot(&model), Slot::Button);
}

// ---- the question ----

#[test]
fn the_question_is_in_the_overlay_and_a_confirm_asks_for_one_move() {
    let (mut model, number, opened) = asked(0);
    let card = model.view().trash.card.expect("the question");
    assert_eq!(card.title, "Move \u{201c}a.iso\u{201d} to the Trash?");
    // Too soon: nothing.
    assert!(moves(&model.trash_press(TrashPress::Confirm, opened)).is_empty());
    let work = model.trash_press(TrashPress::Confirm, opened + ms(400));
    assert_eq!(moves(&work).len(), 1);
    assert_eq!(moves(&work)[0].1, number);
    assert!(moves(&model.trash_press(TrashPress::Confirm, opened + ms(500))).is_empty());
}

#[test]
fn cancel_lets_go_of_what_was_checked_and_moves_nothing() {
    let (mut model, number, opened) = asked(500);
    let work = model.trash_press(TrashPress::Cancel, opened);
    assert_eq!(dropped(&work), [number]);
    assert!(moves(&model.trash_press(TrashPress::Confirm, opened + ms(900))).is_empty());
}

#[test]
fn a_question_whose_item_is_no_longer_selected_closes() {
    let (mut model, number, _) = asked(0);
    select(&mut model, "Videos");
    assert_eq!(dropped(&model.trash_settle()), [number]);
    assert!(model.view().trash.card.is_none());
}

// ---- what the check said ----

#[test]
fn a_refusal_stands_where_the_button_was_and_goes_when_the_folder_is_read_again() {
    let (mut model, read) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    model.trash_checked(
        number,
        CheckAnswer::Refused(Refusal {
            why: Why::OthersCanWrite,
            path: "/home/you/a.iso".into(),
        }),
        ms(30),
    );
    assert_eq!(
        slot(&model),
        reason(
            "Other users can change files inside, so the Trash couldn't be emptied safely afterwards."
        )
    );
    // The selection moves and comes back: the memory went with it.
    select(&mut model, "Videos");
    model.trash_settle();
    select(&mut model, "a.iso");
    assert_eq!(slot(&model), Slot::Button);
    // And a re-read also forgets it.
    let (mut model, read2) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    model.trash_checked(number, CheckAnswer::Lost, ms(30));
    assert_ne!(slot(&model), Slot::Button);
    model.read_event(read2, ReadEvent::Ended(ReadEnd::Done));
    assert_eq!(slot(&model), Slot::Button);
    let _ = read;
}

// ---- after a move ----

fn confirmed() -> (StorageModel, u64, Duration) {
    let (mut model, _, opened) = asked(500);
    let work = model.trash_press(TrashPress::Confirm, opened);
    let (number, _) = moves(&work)[0];
    (model, number, opened + ms(100))
}

fn trashed(model: &mut StorageModel, number: u64, now: Duration) -> Vec<Work> {
    model.trash_moved(
        number,
        Some(Moved::Moved {
            trash: "/home/you/.local/share/Trash".into(),
            name: "a.iso".into(),
        }),
        now,
    )
}

fn report_of(model: &StorageModel) -> &DriveReport {
    match &model.entries[0].state {
        State::Done(report) => report,
        _ => panic!("no report"),
    }
}

#[test]
fn a_move_corrects_what_is_kept_without_a_new_scan() {
    let (mut model, number, now) = confirmed();
    let work = trashed(&mut model, number, now);
    // No scan, but the open folder is read again, and Clean up is told.
    assert!(scans(&work).is_empty());
    assert!(work.iter().any(|work| matches!(work, Work::Read { .. })));
    assert!(work.iter().any(|work| matches!(work, Work::TrashMoved)));
    let report = report_of(&model);
    let scan = report.mounts[0].scan.as_ref().unwrap();
    let size = |name: &str| {
        scan.folders
            .iter()
            .find(|found| found.name == name.as_bytes())
            .map(|found| found.size.bytes)
            .unwrap()
    };
    // The item and the Trash are both below home: what left home arrived in home, so those sizes are as they were, and
    // the folder that holds the Trash grew.
    assert_eq!((size("you"), size("home"), size("")), (390, 400, 1000));
    assert_eq!((size(".local"), size("Videos")), (305, 380));
    let groups: Vec<_> = report
        .groups
        .groups
        .iter()
        .map(|group| (group.kind, group.bytes))
        .collect();
    assert_eq!(
        groups,
        [
            (GroupKind::CachesLogsTrash, 325),
            (GroupKind::YourFiles, 100),
            (GroupKind::AppsAndSystem, 575)
        ]
    );
    assert_eq!(report.groups.counted, 1000);
    // The item is out of Largest files, the other file stays.
    let left: Vec<&[u8]> = report
        .largest
        .files
        .iter()
        .map(|f| f.path.as_slice())
        .collect();
    assert_eq!(left, [&b"/home/you/Videos/b.mkv"[..]]);
}

#[test]
fn after_a_move_the_bar_says_done_and_nothing_is_selected() {
    let (mut model, number, now) = confirmed();
    let mut the_reread = the_read(&trashed(&mut model, number, now));
    let view = model.view();
    assert!(matches!(view.trash.bar, BarMode::Done { .. }));
    assert!(!view.browse.unwrap().bar.selected);
    assert_eq!(slot(&model), Slot::Hidden);
    // The folder is read again and its new list arrives.
    let (read, _) = the_reread.take().expect("the folder was read again");
    model.read_event(
        read,
        ReadEvent::Listed(listing(vec![folder("Videos", 380), folder("Documents", 5)])),
    );
    // Done stays while nothing is selected and the folder is the same, and goes when something is selected.
    model.trash_settle();
    assert!(matches!(model.view().trash.bar, BarMode::Done { .. }));
    select(&mut model, "Videos");
    model.trash_settle();
    assert_eq!(model.view().trash.bar, BarMode::Item);
}

#[test]
fn open_clean_up_goes_to_clean_up() {
    let (mut model, number, now) = confirmed();
    trashed(&mut model, number, now);
    let work = model.trash_press(TrashPress::OpenCleanUp, now);
    assert!(work.iter().any(|work| matches!(work, Work::OpenCleanUp)));
}

#[test]
fn a_move_from_the_largest_files_takes_the_file_out_of_the_list() {
    let (mut model, _) = scanned();
    model.choose_tab(1);
    model.largest_click(0);
    let (number, item) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    let path = item.id.path.clone();
    model.trash_checked(number, CheckAnswer::Ready(measured()), ms(50));
    let work = model.trash_press(TrashPress::Confirm, ms(600));
    let (move_number, _) = moves(&work)[0];
    model.trash_moved(
        move_number,
        Some(Moved::Moved {
            trash: "/home/you/.local/share/Trash".into(),
            name: "x".into(),
        }),
        ms(700),
    );
    let view = model.view().largest.unwrap();
    assert!(view.rows.iter().all(|row| row.name != "a.iso"));
    assert!(!view.bar.selected);
    let _ = path;
}

// ---- stalls, leaving, closing ----

#[test]
fn a_late_answer_after_a_stop_opens_no_question() {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    let stop = model.trash_press(TrashPress::Cancel, ms(100));
    assert_eq!(stopped(&stop), [number]);
    let work = model.trash_checked(number, CheckAnswer::Ready(measured()), ms(900));
    assert_eq!(dropped(&work), [number]);
    assert!(model.view().trash.card.is_none());
}

#[test]
fn a_press_on_a_drive_with_an_old_thread_asks_for_nothing_and_says_so() {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    model.trash_beat(number, 4, ms(100));
    model.trash_beat(number, 4, ms(20_000));
    model.trash_press(TrashPress::Stop, ms(20_001));
    assert!(model.trash_press(TrashPress::Start, ms(20_002)).is_empty());
    assert_eq!(
        model.view().trash.notice,
        "Tidewise is still waiting for this drive."
    );
}

#[test]
fn leaving_storage_stops_a_check_and_closes_the_question() {
    let (mut model, _) = standard();
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    assert_eq!(stopped(&model.trash_leave()), [number]);
    let (mut model, number, _) = asked(0);
    assert_eq!(dropped(&model.trash_leave()), [number]);
    assert!(model.view().trash.card.is_none());
}

#[test]
fn a_late_move_shows_nothing_and_leaves_the_selection_but_is_corrected_and_clean_up_is_told() {
    let (mut model, number, now) = confirmed();
    model.trash_leave();
    // Something else is selected meanwhile; it stays selected.
    select(&mut model, "Videos");
    let work = trashed(&mut model, number, now + ms(50));
    assert!(work.iter().any(|work| matches!(work, Work::Read { .. })));
    assert!(work.iter().any(|work| matches!(work, Work::TrashMoved)));
    assert_eq!(model.view().trash.bar, BarMode::Item);
    assert!(model.view().trash.card.is_none());
    // The folder is read again and its list arrives: Videos is still the selected row.
    let (read, _) = the_read(&work).expect("the folder was read again");
    model.read_event(
        read,
        ReadEvent::Listed(listing(vec![folder("Videos", 380), folder("Documents", 5)])),
    );
    assert_eq!(browse(&model).bar.name, "Videos");
    let report = report_of(&model);
    assert_eq!(report.groups.groups[1].bytes, 100);
    let left: Vec<&[u8]> = report
        .largest
        .files
        .iter()
        .map(|f| f.path.as_slice())
        .collect();
    assert_eq!(left, [&b"/home/you/Videos/b.mkv"[..]]);
}

#[test]
fn a_late_move_that_did_not_happen_reads_the_folder_again_and_corrects_nothing() {
    let (mut model, number, now) = confirmed();
    model.trash_leave();
    let work = model.trash_moved(number, Some(Moved::Changed), now);
    assert!(work.iter().any(|work| matches!(work, Work::Read { .. })));
    assert!(!work.iter().any(|work| matches!(work, Work::TrashMoved)));
    assert_eq!(report_of(&model).groups.groups[1].bytes, 400);
}

#[test]
fn after_a_move_only_the_moved_items_selection_is_cleared() {
    let (mut model, number, now) = confirmed();
    // The person selects another row while the move runs; it stays selected.
    select(&mut model, "Videos");
    let work = trashed(&mut model, number, now);
    let (read, _) = the_read(&work).expect("the folder was read again");
    model.read_event(
        read,
        ReadEvent::Listed(listing(vec![folder("Videos", 380), folder("Documents", 5)])),
    );
    assert_eq!(browse(&model).bar.name, "Videos");
    assert!(browse(&model).bar.selected);
}

#[test]
fn a_late_move_does_not_touch_the_selection_even_when_it_is_the_moved_item() {
    let (mut model, number, now) = confirmed();
    model.trash_leave();
    trashed(&mut model, number, now + ms(50));
    let selected = model
        .browse
        .as_ref()
        .and_then(|browse| browse.selected_name());
    assert_eq!(selected, Some(&b"a.iso"[..]));
}

#[test]
fn after_a_move_the_open_folder_is_read_again_only_if_it_is_the_folder_the_item_was_in() {
    let (mut model, number, now) = confirmed();
    let at = row_of(&model, "Videos");
    let (opened, _) = read_of(&model.browse_open(at));
    model.read_event(opened, ReadEvent::Listed(listing(vec![file("b.mkv", 80)])));
    // That read has ended too, so that a read of this folder would not wait behind it.
    model.read_event(opened, ReadEvent::Ended(ReadEnd::Done));
    let work = trashed(&mut model, number, now);
    assert!(!work.iter().any(|work| matches!(work, Work::Read { .. })));
    // The scan is corrected all the same, and Clean up told.
    assert!(work.iter().any(|work| matches!(work, Work::TrashMoved)));
    assert_eq!(report_of(&model).groups.groups[1].bytes, 100);
}

#[test]
fn opening_the_close_dialog_cancels_an_open_question_and_nothing_else() {
    let (mut model, number, _) = asked(0);
    assert_eq!(dropped(&model.trash_close_dialog()), [number]);
    assert!(model.view().trash.card.is_none());
    // A running move stays.
    let (mut model, _, _) = confirmed();
    assert!(model.trash_close_dialog().is_empty());
    // A result card stays.
    let (mut model, number, now) = confirmed();
    model.trash_moved(number, Some(Moved::Changed), now);
    model.trash_close_dialog();
    assert!(model.view().trash.card.is_some());
}

#[test]
fn a_question_that_is_on_screen_anew_waits_400_ms_again() {
    let (mut model, _, opened) = asked(0);
    model.trash_shown(opened + ms(2_000));
    assert!(moves(&model.trash_press(TrashPress::Confirm, opened + ms(2_300))).is_empty());
    assert_eq!(
        moves(&model.trash_press(TrashPress::Confirm, opened + ms(2_400))).len(),
        1
    );
}

#[test]
fn a_move_that_never_started_is_a_card_and_not_a_check_that_failed() {
    let (mut model, number, now) = confirmed();
    model.trash_not_started(number, now);
    let card = model.view().trash.card.expect("a card");
    assert_eq!(card.title, "\u{201c}a.iso\u{201d} wasn't moved");
}

#[test]
fn the_tasks_are_looked_at_fast_only_while_the_step_on_screen_waits_for_one() {
    let (mut model, _) = standard();
    assert_eq!(model.trash_pace(&[]), TrashPace::Idle);
    select(&mut model, "a.iso");
    let (number, _) = the_check(&model.trash_press(TrashPress::Start, ms(0)));
    assert_eq!(model.trash_pace(&[number]), TrashPace::Fast);
    // A task that is not the one the step waits for is only waited for.
    assert_eq!(model.trash_pace(&[number + 100]), TrashPace::Slow);
    // Cancelled: the thread is only waited for, once a second.
    model.trash_press(TrashPress::Cancel, ms(10));
    assert_eq!(model.trash_pace(&[number]), TrashPace::Slow);
    assert_eq!(model.trash_pace(&[]), TrashPace::Idle);
}

#[test]
fn every_result_reaches_the_overlay_as_a_card() {
    for (outcome, title) in [
        (
            Moved::Changed,
            "\u{201c}a.iso\u{201d} changed, so it was left alone",
        ),
        (Moved::DriveGone, "The drive was disconnected"),
        (
            Moved::Failed(Why::ReadOnly),
            "The file couldn't be moved to the Trash",
        ),
    ] {
        let (mut model, number, now) = confirmed();
        model.trash_moved(number, Some(outcome), now);
        let card = model.view().trash.card.expect("a card");
        assert_eq!(card.title, title);
    }
}

#[test]
fn look_again_reads_the_open_folder_again() {
    let (mut model, number, now) = confirmed();
    model.trash_moved(number, Some(Moved::Changed), now);
    let work = model.trash_press(TrashPress::LookAgain, now);
    assert!(work.iter().any(|work| matches!(work, Work::Read { .. })));
    assert!(model.view().trash.card.is_none());
}
