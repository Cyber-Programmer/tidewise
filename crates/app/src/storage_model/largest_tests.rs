//! Tests of the Largest files tab through `StorageModel`, the way the window drives it (WBS 9.5).

use tidewise_core::disk_scan::{Age, BigFile, Group};
use tidewise_core::drive_scan::DriveResult;
use tidewise_core::largest_files::{DriveLargest, LargestPlace};

use super::tests::{GB, backup, list_number, listed, opened_with, report, scans, system};
use super::*;
use crate::storage_browse::BrowseKey;

fn big(path: &str, bytes: u64, group: Group, age: Age) -> BigFile {
    BigFile {
        path: path.as_bytes().to_vec(),
        bytes,
        changed: 1_762_128_000,
        other_names: false,
        group,
        age,
    }
}

fn two_files() -> DriveLargest {
    DriveLargest {
        files: vec![
            big("/home/you/a.mp4", 5 * GB, Group::Videos, Age::Recent),
            big("/home/you/b.zip", 2 * GB, Group::Archives, Age::Old),
        ],
        place: LargestPlace::Home,
        cut: false,
    }
}

/// The system disk finished at 15:40 with two largest files, and a backup drive beside it.
fn finished() -> StorageModel {
    let (mut model, work) = opened_with(vec![system(), backup()]);
    let (number, _) = scans(&work)[0].clone();
    let mut done = report(false, false);
    done.largest = two_files();
    model.finished_at(number, DriveResult::Done(done), "15:40".to_string());
    model
}

fn names(model: &StorageModel) -> Vec<String> {
    model
        .view()
        .largest
        .map(|view| view.rows.iter().map(|row| row.name.clone()).collect())
        .unwrap_or_default()
}

#[test]
fn the_tabs_show_with_a_drive_and_the_largest_files_replace_the_overview() {
    let mut model = finished();
    let view = model.view();
    assert!(view.tabs);
    assert_eq!(view.tab, 0);
    assert!(view.largest.is_none());
    model.choose_tab(1);
    let view = model.view();
    assert_eq!(view.tab, 1);
    assert_eq!(names(&model), ["a.mp4", "b.zip"]);
    let largest = view.largest.unwrap();
    assert_eq!(largest.scan_note, "From the scan at 15:40.");
    model.choose_tab(0);
    assert!(model.view().largest.is_none());
}

#[test]
fn before_a_finished_scan_the_tab_says_so() {
    let (mut model, _work) = opened_with(vec![system(), backup()]);
    model.choose_tab(1);
    let card = model.view().largest.unwrap().card.unwrap();
    assert_eq!(
        card.title,
        "Largest files appear when the scan has finished."
    );
}

#[test]
fn a_folder_that_is_open_takes_the_place_of_the_tabs() {
    let mut model = finished();
    model.choose_tab(1);
    model.press(Press::BrowseTop);
    let view = model.view();
    assert!(view.browse.is_some());
    assert!(!view.tabs);
    assert!(view.largest.is_none());
}

#[test]
fn the_filters_work_and_stay_when_the_tab_is_left_and_come_back() {
    let mut model = finished();
    model.choose_tab(1);
    model.largest_type(2); // Pictures: none
    assert!(names(&model).is_empty());
    assert_eq!(
        model
            .view()
            .largest
            .unwrap()
            .card
            .unwrap()
            .button
            .as_deref(),
        Some("Clear filters")
    );
    model.choose_tab(0);
    model.choose_tab(1);
    assert_eq!(model.view().largest.unwrap().type_current, 2);
    model.largest_clear();
    assert_eq!(names(&model), ["a.mp4", "b.zip"]);
    model.largest_age(2); // over a year: the zip
    assert_eq!(names(&model), ["b.zip"]);
}

#[test]
fn a_click_and_the_keys_select_and_another_drive_clears_the_selection() {
    let mut model = finished();
    model.choose_tab(1);
    model.largest_click(1);
    let rows = model.view().largest.unwrap().rows;
    assert!(rows[1].selected && !rows[0].selected);
    model.largest_key(BrowseKey::Home);
    assert!(model.view().largest.unwrap().rows[0].selected);
    model.select(1);
    model.select(0);
    assert!(
        model
            .view()
            .largest
            .unwrap()
            .rows
            .iter()
            .all(|row| !row.selected)
    );
}

#[test]
fn a_scan_that_finishes_again_clears_the_selection_and_dates_the_list_anew() {
    let mut model = finished();
    model.choose_tab(1);
    model.largest_click(0);
    assert!(model.view().largest.unwrap().rows[0].selected);
    let number = list_number(&model.press(Press::ScanAgain));
    let work = model.listed(
        number,
        listed(vec![system(), backup()]),
        b"mounts 2".to_vec(),
    );
    let (scan, _) = scans(&work)[0].clone();
    let mut done = report(false, false);
    done.largest = two_files();
    model.finished_at(scan, DriveResult::Done(done), "16:05".to_string());
    let view = model.view().largest.unwrap();
    assert!(view.rows.iter().all(|row| !row.selected));
    assert_eq!(view.scan_note, "From the scan at 16:05.");
}

#[test]
fn open_folder_on_largest_files_shows_the_folder_that_holds_the_file() {
    let mut model = finished();
    model.choose_tab(1);
    assert_eq!(model.open_target(), None, "nothing is selected");
    model.largest_click(1);
    assert_eq!(model.open_target(), Some(b"/home/you".to_vec()));
    model.largest_type(2); // Pictures: the selected file is not listed
    assert_eq!(model.open_target(), None);
}

// ---- choosing a filter (layout B: the filters are drop-downs) ----

/// The model of `finished()`, on the Largest tab, with the list scrolled to 300 pixels.
fn scrolled_down() -> StorageModel {
    let mut model = finished();
    model.choose_tab(1);
    model.largest_scrolled(300.0, 200.0, 0.0);
    model
}

#[test]
fn a_filter_that_still_shows_the_selected_file_keeps_it_and_leaves_the_list_where_it_is() {
    // At the top, where the kept row is in view (a kept row that is out of view is scrolled to: see the next test).
    let mut model = finished();
    model.choose_tab(1);
    model.largest_scrolled(0.0, 200.0, 0.0);
    model.largest_click(1); // b.zip
    let before = model.view().largest.unwrap();
    model.largest_age(2); // over a year: b.zip is still listed
    let after = model.view().largest.unwrap();
    assert_eq!(names(&model), ["b.zip"]);
    assert!(after.rows[0].selected, "b.zip is still selected");
    assert_eq!(after.scroll_serial, before.scroll_serial, "the list stays");
}

#[test]
fn a_filter_that_hides_the_selected_file_acts_on_nothing_and_sends_the_list_to_the_top() {
    let mut model = scrolled_down();
    model.largest_click(0); // a.mp4
    let before = model.view().largest.unwrap();
    model.largest_type(4); // Archives and disk images: a.mp4 is not listed
    let after = model.view().largest.unwrap();
    assert_eq!(names(&model), ["b.zip"]);
    assert_eq!(after.scroll, 0.0, "back at the top");
    assert!(after.scroll_serial > before.scroll_serial, "told to scroll");
    // Nothing acts on a file that is not listed: no bar, no Open folder.
    assert!(!after.bar.selected);
    assert_eq!(model.open_target(), None);
    assert!(after.rows.iter().all(|row| !row.selected));
}

#[test]
fn a_filter_with_nothing_selected_still_starts_the_list_at_the_top() {
    let mut model = scrolled_down();
    let before = model.view().largest.unwrap();
    model.largest_type(4);
    let after = model.view().largest.unwrap();
    assert_eq!(after.scroll, 0.0);
    assert!(after.scroll_serial > before.scroll_serial);
}
