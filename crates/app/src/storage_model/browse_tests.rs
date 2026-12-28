//! Tests of browsing folders through `StorageModel`, the way the window drives it (WBS 9.2b).

use std::path::PathBuf;

use tidewise_core::disk_scan::{Coverage, Ended, Folder, MountId, Scan, Size as ScanSize};
use tidewise_core::drive_scan::{DriveResult, MountReport};
use tidewise_core::folder_entries::{Access, Chosen, Entry, Kind, Size};
use tidewise_core::folder_places::Place;
use tidewise_core::folder_read::{Listing, ReadEnd, ReadEvent};
use tidewise_core::scan_plan::Skip;

use super::tests::{
    backup, details, key, list_number, opened_with, report, scans, selected, system,
};
use super::*;
use crate::storage_browse::{BrowseKey, BrowsePress, ReadAsk};

pub(super) fn known(bytes: u64) -> Size {
    Size::Known {
        bytes,
        at_least: false,
    }
}

pub(super) fn entry(name: &str, kind: Kind, size: Size) -> Entry {
    Entry {
        name: name.as_bytes().to_vec(),
        kind,
        size,
        items: None,
        changed: Some(1_781_438_400),
        place: Place::Plain,
        access: Access::Open,
        from_scan: false,
    }
}

pub(super) fn file(name: &str, bytes: u64) -> Entry {
    entry(name, Kind::File, known(bytes))
}

pub(super) fn folder(name: &str, bytes: u64) -> Entry {
    entry(name, Kind::Folder, known(bytes))
}

pub(super) fn listing(entries: Vec<Entry>) -> Listing {
    Listing {
        entries: entries.len(),
        bytes: entries
            .iter()
            .filter_map(|entry| match entry.size {
                Size::Known { bytes, .. } => Some(bytes),
                _ => None,
            })
            .sum(),
        measuring: entries.iter().any(|entry| entry.size == Size::Measuring),
        from_scan: entries.iter().any(|entry| entry.from_scan),
        cut: false,
        pinned_gone: false,
        partial: false,
        chosen: Chosen {
            entries,
            more: None,
        },
    }
}

/// A scan of one mount with the folders given as (name, parent, level, bytes, items).
pub(super) fn scan_with(folders: &[(&str, Option<usize>, usize, u64, u64)], ended: Ended) -> Scan {
    let folders: Vec<Folder> = folders
        .iter()
        .map(|(name, parent, level, bytes, items)| Folder {
            name: name.as_bytes().to_vec(),
            parent: *parent,
            level: *level,
            size: ScanSize {
                bytes: *bytes,
                items: *items,
            },
            coverage: Coverage::Full,
        })
        .collect();
    Scan {
        mount_id: MountId::Unique(1),
        counted: folders.first().map(|top| top.size).unwrap_or_default(),
        folders,
        watched: Vec::new(),
        looked: 0,
        ended,
        other_mounts: 0,
        skipped: 0,
        changed: 0,
        vanished_folders: 0,
        vanished_files: 0,
        io_errors: 0,
        other_errors: 0,
        unreadable: 0,
        unreadable_list: Vec::new(),
        largest: Default::default(),
    }
}

pub(super) fn the_read(work: &[Work]) -> Option<(u64, ReadAsk)> {
    work.iter().find_map(|work| match work {
        Work::Read { number, ask } => Some((*number, (**ask).clone())),
        _ => None,
    })
}

pub(super) fn read_of(work: &[Work]) -> (u64, ReadAsk) {
    the_read(work).expect("a folder read was asked for")
}

fn stop_reads(work: &[Work]) -> Vec<u64> {
    work.iter()
        .filter_map(|work| match work {
            Work::StopRead { number } => Some(*number),
            _ => None,
        })
        .collect()
}

/// The system disk and a backup drive, the system disk scanned with the given report, home at `/home/you`.
pub(super) fn model_with(report: DriveReport) -> StorageModel {
    let mut model = StorageModel::new();
    let number = list_number(&model.opened());
    let mut backup = backup();
    backup.drive.mounts = vec![details("/mnt/backup", "ext4", 7)];
    let work = model.listed(
        number,
        Listed {
            drives: vec![system(), backup],
            left_out: Vec::new(),
            home: Some("/home/you".into()),
        },
        b"mounts 1".to_vec(),
    );
    model.finished(scans(&work)[0].0, DriveResult::Done(report));
    model
}

/// Browsing the home folder, the first list arrived.
pub(super) fn browsing(entries: Vec<Entry>) -> (StorageModel, u64, ReadAsk) {
    let mut model = model_with(report(false, false));
    let (number, ask) = read_of(&model.press(Press::BrowseHome));
    model.read_event(number, ReadEvent::Listed(listing(entries)));
    (model, number, ask)
}

pub(super) fn browse(model: &StorageModel) -> BrowseView {
    model.view().browse.expect("the browsing screen")
}

fn row_names(model: &StorageModel) -> Vec<String> {
    browse(model)
        .rows
        .iter()
        .map(|row| row.name.clone())
        .collect()
}

use crate::storage_browse::BrowseView;
use tidewise_core::drive_scan::DriveReport;

#[test]
fn browse_buttons_read_home_root_and_the_top_of_the_drive() {
    let mut model = model_with(report(false, false));
    let (_, home) = read_of(&model.press(Press::BrowseHome));
    assert_eq!(home.folder, PathBuf::from("/home/you"));
    assert_eq!(home.drive.name, "System disk");
    let mut model = model_with(report(false, false));
    let (_, root) = read_of(&model.press(Press::BrowseRoot));
    assert_eq!(root.folder, PathBuf::from("/"));
    // The top of the backup drive is its own mount, not "/".
    let mut model = model_with(report(false, false));
    let number = scans(&model.select(1))[0].0;
    model.finished(number, DriveResult::Done(report(false, false)));
    let (_, top) = read_of(&model.press(Press::BrowseTop));
    assert_eq!(top.folder, PathBuf::from("/mnt/backup"));
}

#[test]
fn nothing_is_browsed_before_the_scan_is_done() {
    let (mut model, _) = opened_with(vec![system()]);
    assert!(model.press(Press::BrowseHome).is_empty());
    assert!(model.view().browse.is_none());
}

#[test]
fn while_the_folder_is_read_there_is_a_card_with_stop_and_the_path() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    let view = browse(&model);
    assert!(view.reading);
    let card = view.card.expect("a reading card");
    assert_eq!(card.title, "Reading this folder\u{2026}");
    assert_eq!(card.buttons, [(BrowsePress::Stop, "Stop".to_string())]);
    let texts: Vec<_> = view.crumbs.iter().map(|part| part.text.as_str()).collect();
    assert_eq!(texts, ["System disk", "home", "you"]);
    // Stop is asked for once.
    assert_eq!(stop_reads(&model.browse_press(BrowsePress::Stop)), [number]);
    assert!(stop_reads(&model.browse_press(BrowsePress::Stop)).is_empty());
}

#[test]
fn the_list_shows_at_once_with_its_summary_and_the_overview_is_out_of_the_way() {
    let (model, _, _) = browsing(vec![file("b.txt", 10), folder("Videos", 5_000_000)]);
    let view = model.view();
    assert!(view.panel.is_none() && view.rows.is_empty() && view.drives.is_empty());
    let browse = view.browse.unwrap();
    assert!(!browse.reading && browse.card.is_none());
    assert_eq!(browse.summary, "5.0 MB \u{b7} 2 items \u{b7} largest first");
    assert_eq!(row_names(&model), ["b.txt", "Videos"]);
}

#[test]
fn the_selected_item_stays_selected_when_sizes_arrive_and_the_rows_move() {
    let (mut model, number, _) = browsing(vec![
        folder("Docs", 0),
        entry("Videos", Kind::Folder, Size::Measuring),
        file("note.txt", 10),
    ]);
    model.browse_click(0);
    assert_eq!(browse(&model).bar.name, "Docs");
    model.read_event(
        number,
        ReadEvent::Measured(listing(vec![
            folder("Videos", 9_000_000_000),
            file("note.txt", 10),
            folder("Docs", 0),
        ])),
    );
    let view = browse(&model);
    assert_eq!(view.bar.name, "Docs");
    let selected: Vec<_> = view.rows.iter().filter(|row| row.selected).collect();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name, "Docs");
}

#[test]
fn after_sizes_arrive_the_selected_row_is_scrolled_into_view() {
    let mut rows: Vec<Entry> = (0..40)
        .map(|number| entry(&format!("f{number:02}"), Kind::File, Size::Unknown))
        .collect();
    rows.push(folder("Target", 0));
    let (mut model, number, _) = browsing(rows);
    model.browse_resized(208.0);
    model.browse_click(40);
    let before = browse(&model).scroll;
    // Target becomes the largest: it moves to the top, and the list must follow it.
    let mut after: Vec<Entry> = (0..40)
        .map(|number| entry(&format!("f{number:02}"), Kind::File, Size::Unknown))
        .collect();
    after.insert(0, folder("Target", 9_000_000_000));
    model.read_event(number, ReadEvent::Measured(listing(after)));
    let view = browse(&model);
    let index = view.rows.iter().position(|row| row.selected).unwrap();
    assert_eq!(index, 0);
    assert!(view.scroll <= index as f32 * crate::storage_browse::ROW_HEIGHT);
    assert!(before >= view.scroll);
}

#[test]
fn opening_a_folder_keeps_the_way_back_and_back_returns_to_the_same_item_and_scroll() {
    let (mut model, first, _) = browsing(vec![
        file("a.txt", 30),
        folder("Videos", 20),
        file("c.txt", 10),
    ]);
    model.browse_scrolled(40.0);
    model.browse_click(1);
    model.read_event(first, ReadEvent::Ended(ReadEnd::Done));
    let (number, ask) = read_of(&model.browse_key(BrowseKey::Open));
    assert_eq!(ask.folder, PathBuf::from("/home/you/Videos"));
    let texts: Vec<_> = browse(&model)
        .crumbs
        .iter()
        .map(|part| part.text.clone())
        .collect();
    assert_eq!(texts, ["System disk", "home", "you", "Videos"]);
    model.read_event(
        number,
        ReadEvent::Listed(listing(vec![file("clip.mp4", 5)])),
    );
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));

    let (again, ask) = read_of(&model.browse_key(BrowseKey::Back));
    assert_eq!(ask.folder, PathBuf::from("/home/you"));
    model.read_event(
        again,
        ReadEvent::Listed(listing(vec![
            file("a.txt", 30),
            folder("Videos", 20),
            file("c.txt", 10),
        ])),
    );
    let view = browse(&model);
    assert_eq!(view.bar.name, "Videos");
    assert!(view.rows.get(1).is_some_and(|row| row.selected));
    assert!((view.scroll - 40.0).abs() < 1e-3, "{}", view.scroll);
}

#[test]
fn back_from_the_first_place_returns_to_the_overview() {
    let (mut model, _, _) = browsing(vec![file("a", 1)]);
    let work = model.browse_press(BrowsePress::Back);
    assert!(model.view().browse.is_none());
    assert!(model.view().panel.is_some());
    assert!(stop_reads(&work).len() <= 1);
}

#[test]
fn a_double_click_opens_what_was_selected_not_what_moved_under_the_pointer() {
    let (mut model, number, _) = browsing(vec![folder("A", 20), folder("B", 10)]);
    // Two quick clicks on row 0, nothing changed in between: the selected folder opens.
    model.browse_click(0);
    model.browse_click(0);
    let (_, ask) = read_of(&model.browse_double(0));
    assert_eq!(ask.folder, PathBuf::from("/home/you/A"));

    // Again, but the rows change between the two clicks: the second click only selects.
    let (mut model, number2, _) = browsing(vec![folder("A", 20), folder("B", 10)]);
    let _ = number;
    model.browse_click(0);
    model.read_event(
        number2,
        ReadEvent::Measured(listing(vec![folder("B", 90), folder("A", 20)])),
    );
    model.browse_click(0);
    assert!(model.browse_double(0).is_empty());
    assert_eq!(browse(&model).bar.name, "B");
    assert!(model.view().browse.is_some());
}

#[test]
fn enter_opens_a_folder_but_a_file_a_locked_folder_and_a_link_do_nothing() {
    let mut locked = entry("lost+found", Kind::Folder, Size::Unknown);
    locked.access = Access::Administrator;
    let link = entry("current", Kind::Link(b"/usr".to_vec()), Size::Unknown);
    let mut proc = entry("proc", Kind::Folder, Size::Unknown);
    proc.place = Place::NotOnDisk;
    let (mut model, _, _) = browsing(vec![
        file("a.txt", 30),
        locked,
        link,
        proc,
        folder("Docs", 5),
    ]);
    for index in 0..4 {
        model.browse_click(index);
        assert!(
            model.browse_key(BrowseKey::Open).is_empty(),
            "row {index} should not open"
        );
        assert!(model.browse_open(index).is_empty());
        assert!(model.browse_double(index).is_empty());
    }
    model.browse_click(4);
    assert!(the_read(&model.browse_key(BrowseKey::Open)).is_some());
}

#[test]
fn keys_move_the_selection_and_the_list_only_as_far_as_needed() {
    let entries: Vec<Entry> = (0..100)
        .map(|n| file(&format!("f{n:03}"), 1_000 - n))
        .collect();
    let (mut model, _, _) = browsing(entries);
    model.browse_resized(208.0); // four rows
    model.browse_key(BrowseKey::Down);
    assert_eq!(browse(&model).bar.name, "f000");
    let start = browse(&model);
    assert!(start.scroll.abs() < 1e-3);
    for _ in 0..4 {
        model.browse_key(BrowseKey::Down);
    }
    let view = browse(&model);
    assert_eq!(view.bar.name, "f004");
    assert!((view.scroll - 52.0).abs() < 1e-3, "{}", view.scroll);
    assert!(view.scroll_serial > start.scroll_serial);
    model.browse_key(BrowseKey::PageDown);
    assert_eq!(browse(&model).bar.name, "f008");
    model.browse_key(BrowseKey::End);
    let end = browse(&model);
    assert_eq!(end.bar.name, "f099");
    assert!((end.scroll - (100.0 * 52.0 - 208.0)).abs() < 1e-3);
    model.browse_key(BrowseKey::Home);
    let top = browse(&model);
    assert_eq!(top.bar.name, "f000");
    assert!(top.scroll.abs() < 1e-3);
    model.browse_key(BrowseKey::Up);
    assert_eq!(browse(&model).bar.name, "f000");
}

#[test]
fn selecting_with_the_mouse_never_moves_the_list() {
    let entries: Vec<Entry> = (0..100)
        .map(|n| file(&format!("f{n:03}"), 1_000 - n))
        .collect();
    let (mut model, _, _) = browsing(entries);
    model.browse_resized(208.0);
    model.browse_scrolled(300.0);
    let before = browse(&model);
    for index in [6, 7, 5, 9] {
        model.browse_click(index);
        let after = browse(&model);
        assert_eq!(after.scroll_serial, before.scroll_serial);
        assert!((after.scroll - 300.0).abs() < 1e-3);
    }
}

#[test]
fn the_selected_name_is_shared_with_the_reader() {
    let (mut model, _, ask) = browsing(vec![file("a.txt", 1), file("b.txt", 1)]);
    assert_eq!(*ask.pin.0.lock().unwrap(), None);
    model.browse_click(1);
    assert_eq!(*ask.pin.0.lock().unwrap(), Some(b"b.txt".to_vec()));
}

#[test]
fn a_selected_item_that_is_gone_is_cleared_and_the_bar_says_so() {
    let (mut model, number, _) = browsing(vec![file("a.txt", 1), file("b.txt", 1)]);
    model.browse_click(1);
    let mut after = listing(vec![file("a.txt", 1)]);
    after.pinned_gone = true;
    model.read_event(number, ReadEvent::Measured(after));
    let view = browse(&model);
    assert!(!view.bar.selected);
    assert_eq!(view.bar.empty, "That item isn't there any more.");
    assert!(view.rows.iter().all(|row| !row.selected));
    model.browse_click(0);
    assert!(browse(&model).bar.selected);
}

#[test]
fn an_empty_folder_a_missing_one_and_one_that_cannot_be_read_have_cards_with_a_way_back() {
    for (ended, title) in [
        (ReadEnd::NotThere, "This folder isn't there any more"),
        (ReadEnd::CantRead, "Tidewise can't read this folder"),
    ] {
        let mut model = model_with(report(false, false));
        let (number, _) = read_of(&model.press(Press::BrowseHome));
        model.read_event(number, ReadEvent::Ended(ended));
        let card = browse(&model).card.expect("a card");
        assert_eq!(card.title, title);
        assert_eq!(card.buttons, [(BrowsePress::Back, "Back".to_string())]);
    }
    let (mut model, number, _) = browsing(Vec::new());
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    let card = browse(&model).card.expect("a card");
    assert_eq!(card.title, "This folder is empty.");
    assert_eq!(card.buttons, [(BrowsePress::Back, "Back".to_string())]);
}

#[test]
fn a_stopped_read_says_so_with_read_again_and_keeps_what_was_listed() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    model.browse_press(BrowsePress::Stop);
    model.read_event(number, ReadEvent::Ended(ReadEnd::Stopped));
    let card = browse(&model).card.expect("a card");
    assert_eq!(card.title, "You stopped reading this folder");
    assert_eq!(
        card.buttons,
        [
            (BrowsePress::ReadAgain, "Read again".to_string()),
            (BrowsePress::Back, "Back".to_string())
        ]
    );
    let (again, ask) = read_of(&model.browse_press(BrowsePress::ReadAgain));
    assert_eq!(ask.folder, PathBuf::from("/home/you"));
    // Stopped after the list arrived: the list stays, with a note, sizes not shown.
    model.read_event(
        again,
        ReadEvent::Listed(listing(vec![entry("Big", Kind::Folder, Size::Measuring)])),
    );
    model.read_event(again, ReadEvent::Ended(ReadEnd::Stopped));
    let view = browse(&model);
    assert_eq!(view.rows.len(), 1);
    assert!(view.card.is_none());
    let note = view.notice.expect("a note");
    assert_eq!(
        note.body,
        ["You stopped reading this folder. Folder sizes aren't shown."]
    );
    assert_eq!(
        note.buttons,
        [(BrowsePress::ReadAgain, "Read again".to_string())]
    );
}

#[test]
fn a_drive_that_goes_while_a_folder_is_read_is_disconnected_and_after_it_is_removed() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    model.read_event(number, ReadEvent::Ended(ReadEnd::DriveGone));
    let view = model.view();
    assert!(view.browse.is_none());
    assert_eq!(view.cards[0].title, "System disk was disconnected");

    // The list is shown and done; then the mounts change and the drive is not in the list any more.
    let (mut model, number, _) = browsing(vec![file("a", 1)]);
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    let again = list_number(&model.mounts_changed(b"mounts 2"));
    let work = model.listed(
        again,
        Listed {
            drives: vec![backup()],
            ..Listed::default()
        },
        b"mounts 2".to_vec(),
    );
    assert!(stop_reads(&work).is_empty());
    let view = model.view();
    assert!(view.browse.is_none());
    assert_eq!(view.cards[0].title, "System disk was removed");
}

#[test]
fn a_drive_that_goes_during_a_read_stops_the_read() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    let again = list_number(&model.mounts_changed(b"mounts 2"));
    let work = model.listed(
        again,
        Listed {
            drives: vec![backup()],
            ..Listed::default()
        },
        b"mounts 2".to_vec(),
    );
    assert!(stop_reads(&work).contains(&number));
    assert_eq!(model.view().cards[0].title, "System disk was disconnected");
}

#[test]
fn coming_back_to_storage_reads_the_same_folder_again_and_keeps_the_place() {
    let (mut model, number, _) = browsing(vec![file("a", 5), file("b", 4), file("c", 3)]);
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    model.browse_click(2);
    model.browse_scrolled(30.0);
    let work = model.opened();
    let (again, ask) = read_of(&work);
    assert_eq!(ask.folder, PathBuf::from("/home/you"));
    model.read_event(
        again,
        ReadEvent::Listed(listing(vec![file("a", 5), file("b", 4), file("c", 3)])),
    );
    let view = browse(&model);
    assert_eq!(view.bar.name, "c");
    assert!((view.scroll - 30.0).abs() < 1e-3);
}

#[test]
fn same_files_open_the_other_path_and_another_drive_opens_that_drive_on_its_own() {
    let mut same = entry("twin", Kind::Folder, Size::Unknown);
    same.place = Place::SameFiles("/home".into());
    let mut other = entry("backup", Kind::Folder, Size::Unknown);
    other.place = Place::AnotherDrive(key(2));
    let (mut model, _, _) = browsing(vec![same, other]);
    model.browse_click(0);
    let (_, ask) = read_of(&model.browse_open(0));
    assert_eq!(ask.folder, PathBuf::from("/home"));
    // The way back from there returns here.
    let (mut model, _, _) = browsing(vec![
        {
            let mut one = entry("twin", Kind::Folder, Size::Unknown);
            one.place = Place::SameFiles("/home".into());
            one
        },
        {
            let mut two = entry("backup", Kind::Folder, Size::Unknown);
            two.place = Place::AnotherDrive(key(2));
            two
        },
    ]);
    let work = model.browse_open(1);
    assert!(the_read(&work).is_none());
    assert!(model.view().browse.is_none());
    assert_eq!(selected(&model), ["Backup drive"]);
}

#[test]
fn a_part_of_the_path_opens_that_folder_and_goes_back_when_it_is_on_the_way() {
    let (mut model, first, _) = browsing(vec![folder("Videos", 20)]);
    model.read_event(first, ReadEvent::Ended(ReadEnd::Done));
    model.browse_click(0);
    let (number, _) = read_of(&model.browse_key(BrowseKey::Open));
    model.read_event(number, ReadEvent::Listed(listing(vec![file("x", 1)])));
    // The last part is where the person is: nothing happens.
    assert!(model.browse_crumb(3).is_empty());
    // "you" is on the way back: that place is read again.
    let (second, ask) = read_of(&model.browse_crumb(2));
    assert_eq!(ask.folder, PathBuf::from("/home/you"));
    model.read_event(second, ReadEvent::Ended(ReadEnd::Stopped));
    // "System disk" is not: its place is pushed, and "/" is read.
    let (_, ask) = read_of(&model.browse_crumb(0));
    assert_eq!(ask.folder, PathBuf::from("/"));
    // And back from "/" returns to /home/you.
    let (_, ask) = read_of(&model.browse_key(BrowseKey::Back));
    assert_eq!(ask.folder, PathBuf::from("/home/you"));
}

#[test]
fn an_answer_for_an_old_read_changes_nothing() {
    let (mut model, number, _) = browsing(vec![file("a", 1)]);
    model.read_event(number + 100, ReadEvent::Listed(listing(vec![file("z", 1)])));
    model.read_event(number + 100, ReadEvent::Ended(ReadEnd::NotThere));
    assert_eq!(row_names(&model), ["a"]);
    assert!(browse(&model).card.is_none());
}

#[test]
fn the_scan_time_is_said_only_when_a_size_comes_from_the_scan() {
    let mut model = StorageModel::new();
    let number = list_number(&model.opened());
    let work = model.listed(
        number,
        Listed {
            drives: vec![system()],
            home: Some("/home/you".into()),
            ..Listed::default()
        },
        b"m".to_vec(),
    );
    model.finished_at(
        scans(&work)[0].0,
        DriveResult::Done(report(false, false)),
        "15:40".into(),
    );
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    let mut from_scan = folder("Docs", 5);
    from_scan.from_scan = true;
    model.read_event(number, ReadEvent::Listed(listing(vec![from_scan])));
    assert_eq!(
        browse(&model).scan_note,
        "Folder sizes are from the scan at 15:40."
    );
    model.read_event(
        number,
        ReadEvent::Measured(listing(vec![folder("Docs", 5)])),
    );
    assert_eq!(browse(&model).scan_note, "");
}

#[test]
fn the_reader_is_given_the_sizes_the_finished_scan_knows() {
    let top = scan_with(
        &[
            ("", None, 0, 1_000, 50),
            ("usr", Some(0), 1, 600, 20),
            ("home", Some(0), 1, 400, 30),
        ],
        Ended::Whole,
    );
    let mut finished = report(false, false);
    finished.mounts = vec![MountReport {
        mount: details("/", "ext4", 1),
        scan: Ok(top),
        gone: false,
    }];
    finished.skips = vec![Skip {
        path: "/data/home".into(),
        same_as: "/home".into(),
    }];
    let mut model = model_with(finished);
    let (_, ask) = read_of(&model.press(Press::BrowseRoot));
    let known = ask.known.expect("sizes from the scan");
    assert_eq!(known.get(&b"usr"[..]).map(|size| size.bytes), Some(600));
    assert_eq!(ask.skips.len(), 1);
    assert_eq!(ask.mount_sizes.len(), 1);
    assert!(
        ask.drives
            .iter()
            .any(|(drive, points)| *drive == key(1) && points == &[PathBuf::from("/")])
    );
}

#[test]
fn a_partial_read_keeps_what_was_read_and_says_so_with_read_again() {
    let (mut model, number, _) = browsing(vec![file("a.txt", 30), file("b.txt", 10)]);
    let mut partial = listing(vec![file("a.txt", 30), file("b.txt", 10)]);
    partial.partial = true;
    model.read_event(number, ReadEvent::Measured(partial));
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    let view = browse(&model);
    assert_eq!(row_names(&model), ["a.txt", "b.txt"]);
    assert!(view.card.is_none());
    assert!(view.summary.starts_with("at least "), "{}", view.summary);
    let note = view.notice.expect("a note");
    assert_eq!(
        note.body,
        ["Tidewise couldn't read everything in this folder."]
    );
    assert_eq!(
        note.buttons,
        [(BrowsePress::ReadAgain, "Read again".to_string())]
    );
}

#[test]
fn a_partial_list_with_nothing_in_it_is_never_called_an_empty_folder() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    let mut partial = listing(Vec::new());
    partial.partial = true;
    model.read_event(number, ReadEvent::Listed(partial));
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    let card = browse(&model).card.expect("a card");
    assert_eq!(
        card.title,
        "Tidewise couldn't read everything in this folder"
    );
    assert_eq!(
        card.buttons,
        [
            (BrowsePress::ReadAgain, "Read again".to_string()),
            (BrowsePress::Back, "Back".to_string())
        ]
    );
}

#[test]
fn a_selected_item_gone_when_the_folder_is_read_again_says_so() {
    for flagged in [true, false] {
        let (mut model, number, _) = browsing(vec![file("a.txt", 3), file("b.txt", 2)]);
        model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
        model.browse_click(1);
        let (again, _) = read_of(&model.opened());
        let mut after = listing(vec![file("a.txt", 3)]);
        after.pinned_gone = flagged;
        model.read_event(again, ReadEvent::Listed(after));
        let view = browse(&model);
        assert!(!view.bar.selected, "flagged {flagged}");
        assert_eq!(view.bar.empty, "That item isn't there any more.");
    }
}

/// The backup drive with two mounts, `/mnt/backup` first and `/srv/data/b` second.
fn two_mounts() -> StorageModel {
    let mut model = StorageModel::new();
    let number = list_number(&model.opened());
    let mut backup = backup();
    backup.drive.mounts = vec![
        details("/mnt/backup", "ext4", 7),
        details("/srv/data/b", "ext4", 8),
    ];
    let work = model.listed(
        number,
        Listed {
            drives: vec![system(), backup],
            left_out: Vec::new(),
            home: Some("/home/you".into()),
        },
        b"mounts 1".to_vec(),
    );
    let _ = work;
    let number = scans(&model.select(1))[0].0;
    model.finished(number, DriveResult::Done(report(false, false)));
    model
}

#[test]
fn the_path_parts_of_a_place_on_another_mount_of_the_drive_are_right() {
    let mut model = two_mounts();
    let (number, ask) = read_of(&model.press(Press::BrowseTop));
    assert_eq!(ask.folder, PathBuf::from("/mnt/backup"));
    let mut same = entry("twin", Kind::Folder, Size::Unknown);
    same.place = Place::SameFiles("/srv/data/b/x/y".into());
    model.read_event(number, ReadEvent::Listed(listing(vec![same])));
    let (_, ask) = read_of(&model.browse_open(0));
    assert_eq!(ask.folder, PathBuf::from("/srv/data/b/x/y"));
    let texts: Vec<_> = browse(&model)
        .crumbs
        .iter()
        .map(|part| (part.text.clone(), part.depth))
        .collect();
    assert_eq!(
        texts,
        [
            ("Backup drive".to_string(), 0),
            ("x".to_string(), 1),
            ("y".to_string(), 2)
        ]
    );
    // The parts open what they show: the mount that holds the folder, then the folder below it.
    let (_, ask) = read_of(&model.browse_crumb(1));
    assert_eq!(ask.folder, PathBuf::from("/srv/data/b/x"));
    let (_, ask) = read_of(&model.browse_crumb(0));
    assert_eq!(ask.folder, PathBuf::from("/srv/data/b"));
}

#[test]
fn the_list_takes_the_focus_when_it_arrives_and_not_when_sizes_or_clicks_change() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    let before = browse(&model).focus_serial;
    model.read_event(
        number,
        ReadEvent::Listed(listing(vec![
            file("a", 5),
            entry("d", Kind::Folder, Size::Measuring),
        ])),
    );
    let arrived = browse(&model).focus_serial;
    assert_ne!(arrived, before);
    model.browse_click(0);
    model.read_event(
        number,
        ReadEvent::Measured(listing(vec![file("a", 5), folder("d", 1)])),
    );
    assert_eq!(browse(&model).focus_serial, arrived);
    // Back reads a folder again: its list arrives and takes the focus too.
    model.browse_click(1);
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    let (next, _) = read_of(&model.browse_key(BrowseKey::Open));
    model.read_event(next, ReadEvent::Listed(listing(vec![file("x", 1)])));
    let (again, _) = read_of(&model.browse_key(BrowseKey::Back));
    model.read_event(again, ReadEvent::Listed(listing(vec![file("a", 5)])));
    assert_ne!(browse(&model).focus_serial, arrived);
}

#[test]
fn only_the_card_of_a_read_in_progress_is_busy() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    assert!(browse(&model).card.expect("a card").busy);
    model.read_event(number, ReadEvent::Ended(ReadEnd::NotThere));
    assert!(!browse(&model).card.expect("a card").busy);
}

// ---- a folder read that does not end (WBS 9.11) ----

const WAITING: &str = "Tidewise is still waiting for this folder.";

/// The home folder listed and read to its end, with a folder `Videos` in it.
fn home_with_videos() -> StorageModel {
    let (mut model, number, _) = browsing(vec![folder("Videos", 20), file("a", 1)]);
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    model
}

/// Opens `Videos`; its read's number.
fn open_videos(model: &mut StorageModel) -> u64 {
    read_of(&model.browse_open(0)).0
}

fn back(model: &mut StorageModel) -> u64 {
    let (number, ask) = read_of(&model.browse_press(BrowsePress::Back));
    assert_eq!(ask.folder, PathBuf::from("/home/you"));
    model.read_event(
        number,
        ReadEvent::Listed(listing(vec![folder("Videos", 20), file("a", 1)])),
    );
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    number
}

fn assert_waiting(model: &StorageModel) {
    let view = browse(model);
    assert!(view.reading);
    let card = view.card.expect("the waiting card");
    assert_eq!(card.title, WAITING);
    assert!(card.busy, "the 200 ms rule, and it never takes the focus");
    assert_eq!(card.buttons, [(BrowsePress::Back, "Back".to_string())]);
}

#[test]
fn back_works_while_a_folder_read_never_ends() {
    let mut model = home_with_videos();
    let stuck = open_videos(&mut model);
    let work = model.browse_press(BrowsePress::Back);
    assert_eq!(stop_reads(&work), [stuck]);
    assert_eq!(read_of(&work).1.folder, PathBuf::from("/home/you"));
}

#[test]
fn a_folder_whose_old_read_still_runs_is_not_read_a_second_time() {
    let mut model = home_with_videos();
    let stuck = open_videos(&mut model);
    back(&mut model);
    // Again and again: no second thread for it.
    for _ in 0..3 {
        assert!(the_read(&model.browse_open(0)).is_none());
        assert_waiting(&model);
        back(&mut model);
    }
    // Waiting for it when the old read ends: it is read then, once.
    assert!(model.browse_open(0).is_empty());
    let work = model.read_event(stuck, ReadEvent::Ended(ReadEnd::Stopped));
    let (number, ask) = read_of(&work);
    assert_eq!(ask.folder, PathBuf::from("/home/you/Videos"));
    assert_eq!(work.len(), 1);
    model.read_event(number, ReadEvent::Listed(listing(vec![file("clip", 5)])));
    assert_eq!(row_names(&model), ["clip"]);
}

#[test]
fn an_old_read_that_ends_after_the_person_left_starts_nothing() {
    let mut model = home_with_videos();
    let stuck = open_videos(&mut model);
    back(&mut model);
    assert!(model.browse_open(0).is_empty());
    back(&mut model);
    assert!(
        model
            .read_event(stuck, ReadEvent::Ended(ReadEnd::Stopped))
            .is_empty()
    );
    // And it can be opened as usual afterwards.
    assert!(the_read(&model.browse_open(0)).is_some());
}

#[test]
fn leaving_browsing_does_not_forget_a_read_that_still_runs() {
    let (mut model, _, _) = browsing(vec![file("a", 1)]);
    model.browse_press(BrowsePress::Back);
    assert!(model.view().browse.is_none());
    assert!(model.press(Press::BrowseHome).is_empty());
    assert_waiting(&model);
}

#[test]
fn stop_leaves_a_read_at_once_and_a_late_list_does_not_replace_the_card() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    assert_eq!(stop_reads(&model.browse_press(BrowsePress::Stop)), [number]);
    let stopped = |model: &StorageModel| {
        let card = browse(model).card.expect("a card");
        assert_eq!(card.title, "You stopped reading this folder");
        assert!(!card.busy);
    };
    stopped(&model);
    model.read_event(number, ReadEvent::Listed(listing(vec![file("late", 1)])));
    model.read_event(number, ReadEvent::Measured(listing(vec![file("late", 1)])));
    stopped(&model);
    assert!(row_names(&model).is_empty());
    model.read_event(number, ReadEvent::Ended(ReadEnd::Done));
    stopped(&model);
}

#[test]
fn stop_after_the_list_arrived_keeps_it_with_the_note() {
    let (mut model, number, _) = browsing(vec![entry("Big", Kind::Folder, Size::Measuring)]);
    assert_eq!(stop_reads(&model.browse_press(BrowsePress::Stop)), [number]);
    model.read_event(number, ReadEvent::Measured(listing(vec![folder("Big", 9)])));
    let view = browse(&model);
    assert!(view.card.is_none());
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].size, "\u{2013}");
    assert_eq!(
        view.notice.expect("a note").body,
        ["You stopped reading this folder. Folder sizes aren't shown."]
    );
}

#[test]
fn a_stopped_read_that_ends_with_the_drive_gone_still_says_so() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    model.browse_press(BrowsePress::Stop);
    model.read_event(number, ReadEvent::Ended(ReadEnd::DriveGone));
    assert_eq!(model.view().cards[0].title, "System disk was disconnected");
}

#[test]
fn read_again_waits_while_the_old_read_has_not_ended() {
    let mut model = model_with(report(false, false));
    let (number, _) = read_of(&model.press(Press::BrowseHome));
    model.browse_press(BrowsePress::Stop);
    assert!(model.browse_press(BrowsePress::ReadAgain).is_empty());
    assert_waiting(&model);
    let work = model.read_event(number, ReadEvent::Ended(ReadEnd::Stopped));
    assert_eq!(read_of(&work).1.folder, PathBuf::from("/home/you"));
    assert!(
        browse(&model)
            .card
            .expect("a card")
            .title
            .starts_with("Reading")
    );
}

// ---- Open folder (WBS 9.8): which folder the button shows ----

#[test]
fn open_folder_shows_a_selected_folder_itself_and_anything_else_by_its_folder() {
    let mut locked = entry("lost+found", Kind::Folder, Size::Unknown);
    locked.access = Access::Administrator;
    let link = entry("current", Kind::Link(b"/usr".to_vec()), Size::Unknown);
    let mut proc = entry("proc", Kind::Folder, Size::Unknown);
    proc.place = Place::NotOnDisk;
    let mut twin = folder("Twin", 3);
    twin.place = Place::SameFiles(PathBuf::from("/data/Twin"));
    let (mut model, _, _) = browsing(vec![
        folder("Docs", 5),
        file("a.txt", 30),
        locked,
        link,
        proc,
        twin,
    ]);
    assert_eq!(model.open_target(), None, "nothing is selected");
    model.browse_click(0);
    assert_eq!(model.open_target(), Some(b"/home/you/Docs".to_vec()));
    for index in 1..6 {
        model.browse_click(index);
        assert_eq!(
            model.open_target(),
            Some(b"/home/you".to_vec()),
            "row {index} is shown by the folder that holds it"
        );
    }
}

#[test]
fn open_folder_asks_for_the_bytes_of_the_name_not_a_guess_at_its_text() {
    let (mut model, _, _) = browsing(vec![folder("odd\u{fffd}\u{1}name", 5)]);
    model.browse_click(0);
    let want = "/home/you/odd\u{fffd}\u{1}name".as_bytes().to_vec();
    assert_eq!(model.open_target(), Some(want));
}
