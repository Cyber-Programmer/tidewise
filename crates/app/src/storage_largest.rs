//! Largest files in Storage (WBS 9.5, decision 0023, card 6): which of the scan's lists to show for the chosen type
//! and age, the words, the rows, and the selection and keys (shared with browsing through `Cursor`). No Slint types,
//! no threads, no clock: dates take the time zone as an argument.
//!
//! - **One scan, no second one.** The lists come with the finished scan (`DriveLargest`): the 50 largest of each type
//!   group and age group, so every filter is exact.
//! - **"Last changed", never "not opened":** Linux does not reliably record when a file was last opened.
//! - **Files are never opened** and there is no Trash button yet: Enter and Back do nothing here.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use chrono::TimeZone;
use tidewise_core::disk_scan::{Age, BigFile, Group, MOST_PER_LIST};
use tidewise_core::largest_files::{DriveLargest, LargestPlace};

use tidewise_core::shown_text::show;

use crate::clean_view::counted;
use crate::open_folder::folder_to_open;
use crate::storage_browse::ROW_HEIGHT;
use crate::storage_browse_view::{
    Bar, Row, RowKind, bar_for, date_in, empty_bar, figure, row_label, share_of,
};
use crate::storage_cursor::{BrowseKey, Cursor};
use crate::storage_size::storage_size;

/// The type filters, in the order the screen shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TypeFilter {
    #[default]
    All,
    Videos,
    Pictures,
    Music,
    Archives,
    Documents,
    Other,
}

impl TypeFilter {
    pub const ALL: [TypeFilter; 7] = [
        TypeFilter::All,
        TypeFilter::Videos,
        TypeFilter::Pictures,
        TypeFilter::Music,
        TypeFilter::Archives,
        TypeFilter::Documents,
        TypeFilter::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TypeFilter::All => "All",
            TypeFilter::Videos => "Videos",
            TypeFilter::Pictures => "Pictures",
            TypeFilter::Music => "Music",
            TypeFilter::Archives => "Archives and disk images",
            TypeFilter::Documents => "Documents",
            TypeFilter::Other => "Other",
        }
    }

    fn matches(self, group: Group) -> bool {
        match self {
            TypeFilter::All => true,
            TypeFilter::Videos => group == Group::Videos,
            TypeFilter::Pictures => group == Group::Pictures,
            TypeFilter::Music => group == Group::Music,
            TypeFilter::Archives => group == Group::Archives,
            TypeFilter::Documents => group == Group::Documents,
            TypeFilter::Other => group == Group::Other,
        }
    }
}

/// The age filters ("Last changed").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AgeFilter {
    #[default]
    Any,
    OverSixMonths,
    OverAYear,
}

impl AgeFilter {
    pub const ALL: [AgeFilter; 3] = [
        AgeFilter::Any,
        AgeFilter::OverSixMonths,
        AgeFilter::OverAYear,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AgeFilter::Any => "Any time",
            AgeFilter::OverSixMonths => "Over 6 months ago",
            AgeFilter::OverAYear => "Over 1 year ago",
        }
    }

    fn matches(self, age: Age) -> bool {
        match self {
            AgeFilter::Any => true,
            AgeFilter::OverSixMonths => age != Age::Recent,
            AgeFilter::OverAYear => age == Age::Old,
        }
    }
}

/// The files to show: the lists of the chosen types and ages put together, largest first (then by path, as bytes),
/// at most 50.
pub fn pick(files: &[BigFile], types: TypeFilter, age: AgeFilter) -> Vec<&BigFile> {
    let mut chosen: Vec<&BigFile> = files
        .iter()
        .filter(|file| types.matches(file.group) && age.matches(file.age))
        .collect();
    chosen.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    chosen.truncate(MOST_PER_LIST);
    chosen
}

/// The folder and the name of a path, as bytes: "/home/you/VMs/a.iso" is ("/home/you/VMs", "a.iso").
fn split(path: &[u8]) -> (&[u8], &[u8]) {
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(0) => (b"/".as_slice(), path.get(1..).unwrap_or_default()),
        Some(at) => (
            path.get(..at).unwrap_or_default(),
            path.get(at + 1..).unwrap_or_default(),
        ),
        None => (b"".as_slice(), path),
    }
}

/// Where each line of chips breaks: `(first chip, how many)` for every line, as many chips to a line as fit in `width`
/// pixels. A chip is about 9 pixels a character and 36 for its padding, with 8 pixels between chips (an estimate: the
/// layout tests check that no real chip is cut). Every line holds at least one chip, however narrow the room.
pub fn chip_lines(labels: &[String], width: f32) -> Vec<(usize, usize)> {
    const PER_CHARACTER: f32 = 9.0;
    const PADDING: f32 = 36.0;
    const GAP: f32 = 8.0;
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut used = 0.0_f32;
    for (index, label) in labels.iter().enumerate() {
        let chip = label.chars().count() as f32 * PER_CHARACTER + PADDING;
        match lines.last_mut() {
            Some((_, count)) if used + GAP + chip <= width => {
                *count += 1;
                used += GAP + chip;
            }
            _ => {
                lines.push((index, 1));
                used = chip;
            }
        }
    }
    lines
}

/// What the screen has to show for the selected drive.
#[derive(Debug, Clone, Copy)]
pub enum Source<'a> {
    /// A scan of this drive runs, or it is gone: there is no finished scan (yet).
    Waiting,
    /// The drive is not scanned, or its scan failed: a scan can be started.
    NotScanned,
    /// An old scan of this drive is still being waited for: nothing can be started.
    StillWaiting,
    Ready(&'a DriveLargest),
}

/// A message standing in place of the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargestCard {
    pub title: String,
    pub body: Vec<String>,
    /// "Clear filters", when there are filters to clear; "Scan", when the drive is not scanned.
    pub button: Option<String>,
    /// The button starts the scan of the drive (what the other tab's Scan does), instead of clearing the filters.
    pub scan: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LargestView {
    /// The filters show only for a finished scan with a list.
    pub filters: bool,
    pub types: Vec<String>,
    pub type_current: usize,
    pub ages: Vec<String>,
    pub age_current: usize,
    /// "4 files · 15 GB · in your home folder".
    pub summary: String,
    /// "From the scan at 15:40."
    pub scan_note: String,
    /// "The scan didn't finish, so this list may be incomplete."
    pub cut_note: String,
    pub card: Option<LargestCard>,
    pub rows: Vec<Row>,
    pub bar: Bar,
    pub scroll: f32,
    pub scroll_serial: u64,
}

/// The state of the Largest files tab: the filters and the selection. The filters stay for the session.
#[derive(Debug)]
pub struct Largest {
    types: TypeFilter,
    age: AgeFilter,
    cursor: Cursor,
    /// Which scan the selection belongs to.
    scan: Option<String>,
    /// How far down the scrolled page the first row starts, as the screen last said.
    above: f32,
}

impl Default for Largest {
    fn default() -> Self {
        Self::new()
    }
}

impl Largest {
    pub fn new() -> Self {
        Self {
            types: TypeFilter::All,
            age: AgeFilter::Any,
            cursor: Cursor::new(),
            scan: None,
            above: 0.0,
        }
    }

    /// Nothing is selected and no scan is followed: another drive was chosen, or a scan finished.
    pub fn forget(&mut self) {
        self.cursor.select(None);
        self.scan = None;
    }

    /// The selection belongs to the scan `id` of a drive: another scan or another drive clears it.
    pub fn follow(&mut self, id: &str) {
        if self.scan.as_deref() != Some(id) {
            self.cursor.select(None);
            self.scan = Some(id.to_string());
        }
    }

    pub fn choose_type(&mut self, index: usize, source: Source<'_>) {
        if let Some(chosen) = TypeFilter::ALL.get(index) {
            self.types = *chosen;
            self.filters_changed(source);
        }
    }

    pub fn choose_age(&mut self, index: usize, source: Source<'_>) {
        if let Some(chosen) = AgeFilter::ALL.get(index) {
            self.age = *chosen;
            self.filters_changed(source);
        }
    }

    /// A filter was chosen. A selected file that is still listed stays selected and is kept in view; otherwise the new
    /// list starts at its top. A selected file that is not listed is remembered, not shown: the bar and Open folder
    /// only ever look at listed files (`open_target`, `view`), and the row is selected again when a filter lists it.
    fn filters_changed(&mut self, source: Source<'_>) {
        let shown = self.shown(source);
        let keys: Vec<&[u8]> = shown.iter().map(|file| file.path.as_slice()).collect();
        if self.cursor.index_of_selected(&keys).is_some() {
            self.cursor.show_selected(&keys, ROW_HEIGHT, 0.0);
        } else {
            self.cursor.restart_at(0.0);
        }
        self.cursor.rows_changed();
    }

    pub fn clear_filters(&mut self) {
        self.types = TypeFilter::All;
        self.age = AgeFilter::Any;
    }

    /// The files on show now.
    fn shown<'a>(&self, source: Source<'a>) -> Vec<&'a BigFile> {
        match source {
            Source::Ready(data) if data.place != LargestPlace::HomeUnavailable => {
                pick(&data.files, self.types, self.age)
            }
            _ => Vec::new(),
        }
    }

    /// The folder Open folder shows: the one that holds the selected file, when it is on show.
    pub fn open_target(&self, id: &str, source: Source<'_>) -> Option<Vec<u8>> {
        if self.scan.as_deref().is_some_and(|own| own != id) {
            return None;
        }
        let selected = self.cursor.selected()?;
        self.shown(source)
            .iter()
            .any(|file| file.path == selected)
            .then(|| folder_to_open(selected, false))
    }

    pub fn click(&mut self, index: usize, source: Source<'_>) {
        let shown = self.shown(source);
        let keys: Vec<&[u8]> = shown.iter().map(|file| file.path.as_slice()).collect();
        self.cursor.click(index, &keys);
    }

    pub fn key(&mut self, key: BrowseKey, source: Source<'_>) {
        let shown = self.shown(source);
        let keys: Vec<&[u8]> = shown.iter().map(|file| file.path.as_slice()).collect();
        self.cursor.step(key, &keys, ROW_HEIGHT, self.above);
    }

    /// The page was scrolled to `offset` and shows `visible` pixels; the first row starts `above` pixels down it.
    pub fn scrolled(&mut self, offset: f32, visible: f32, above: f32) {
        self.cursor.scrolled(offset);
        self.cursor.resized(visible);
        self.above = above.max(0.0);
    }

    pub fn view<Tz: TimeZone>(
        &self,
        id: &str,
        source: Source<'_>,
        zone: &Tz,
        scan_time: &str,
    ) -> LargestView {
        let mut view = LargestView {
            scroll: self.cursor.scroll(),
            scroll_serial: self.cursor.serial(),
            bar: empty_bar(false),
            ..LargestView::default()
        };
        let card = |title: &str, body: &[&str], button: Option<&str>| LargestCard {
            title: title.to_string(),
            body: body.iter().map(ToString::to_string).collect(),
            button: button.map(ToString::to_string),
            scan: false,
        };
        let data = match source {
            Source::Waiting => {
                view.card = Some(card(
                    "Largest files appear when the scan has finished.",
                    &[],
                    None,
                ));
                return view;
            }
            Source::NotScanned => {
                view.card = Some(LargestCard {
                    scan: true,
                    ..card(
                        "Scan this drive first to see its largest files.",
                        &[],
                        Some("Scan"),
                    )
                });
                return view;
            }
            Source::StillWaiting => {
                view.card = Some(card("Tidewise is still waiting for this drive.", &[], None));
                return view;
            }
            Source::Ready(data) => data,
        };
        if data.place == LargestPlace::HomeUnavailable {
            view.card = Some(card(
                "Tidewise couldn't open your home folder",
                &["Largest files come from your home folder, and it couldn't be found or opened."],
                None,
            ));
            return view;
        }
        view.filters = true;
        view.types = TypeFilter::ALL
            .iter()
            .map(|t| t.label().to_string())
            .collect();
        view.ages = AgeFilter::ALL
            .iter()
            .map(|a| a.label().to_string())
            .collect();
        view.type_current = TypeFilter::ALL
            .iter()
            .position(|t| *t == self.types)
            .unwrap_or(0);
        view.age_current = AgeFilter::ALL
            .iter()
            .position(|a| *a == self.age)
            .unwrap_or(0);
        if data.cut {
            view.cut_note = "The scan didn't finish, so this list may be incomplete.".to_string();
        }
        let shown = self.shown(source);
        if shown.is_empty() {
            let filtered = self.types != TypeFilter::All || self.age != AgeFilter::Any;
            view.card = Some(if filtered {
                card(
                    "No files like that. Try another type or age.",
                    &[],
                    Some("Clear filters"),
                )
            } else {
                card("Tidewise found no files here.", &[], None)
            });
            return view;
        }
        let mine = self.scan.as_deref().is_none_or(|own| own == id);
        let selected = if mine { self.cursor.selected() } else { None };
        let total = shown
            .iter()
            .fold(0_u64, |sum, file| sum.saturating_add(file.bytes));
        let place = match data.place {
            LargestPlace::Home => "in your home folder",
            _ => "on this drive",
        };
        // A full list holds the largest of more files than it shows: it must not read as a count of what matches.
        let what = if shown.len() == MOST_PER_LIST {
            format!("The {MOST_PER_LIST} largest files")
        } else {
            counted(shown.len() as u64, "file", "files")
        };
        view.summary = format!("{what} \u{b7} {} \u{b7} {place}", figure(total, data.cut));
        if !scan_time.is_empty() {
            view.scan_note = format!("From the scan at {scan_time}.");
        }
        let largest = shown.first().map_or(0, |file| file.bytes);
        view.rows = shown
            .iter()
            .map(|file| {
                let (folder, name) = split(&file.path);
                let name = show(name).text;
                let size = storage_size(file.bytes);
                let is_selected = selected == Some(file.path.as_slice());
                let mut detail = show(folder).text;
                let date = date_in(zone, file.changed);
                if !date.is_empty() {
                    detail.push_str(&format!(" \u{b7} last changed {date}"));
                }
                if file.other_names {
                    detail.push_str(" \u{b7} has other names");
                }
                let label = row_label(&name, "file", &size, is_selected);
                Row {
                    name,
                    detail,
                    size,
                    share: share_of(file.bytes, largest),
                    kind: RowKind::File,
                    can_open: false,
                    selected: is_selected,
                    label,
                }
            })
            .collect();
        view.bar = match shown
            .iter()
            .find(|file| selected == Some(file.path.as_slice()))
        {
            Some(file) => {
                let (_, name) = split(&file.path);
                let mut facts = vec![storage_size(file.bytes)];
                let date = date_in(zone, file.changed);
                if !date.is_empty() {
                    facts.push(format!("last changed {date}"));
                }
                if file.other_names {
                    facts.push("has other names".to_string());
                }
                bar_for(&file.path, name, &facts)
            }
            None => empty_bar(false),
        };
        view
    }

    #[cfg(test)]
    fn selected(&self) -> Option<&[u8]> {
        self.cursor.selected()
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    const GB: u64 = 1_000_000_000;
    // 3 Nov 2025 and 11 Apr 2026, UTC.
    const NOV: i64 = 1_762_128_000;
    const APR: i64 = 1_775_865_600;

    fn file(path: &str, bytes: u64, group: Group, age: Age) -> BigFile {
        BigFile {
            path: path.as_bytes().to_vec(),
            bytes,
            changed: NOV,
            other_names: false,
            group,
            age,
        }
    }

    fn list(files: Vec<BigFile>) -> DriveLargest {
        DriveLargest {
            files,
            place: LargestPlace::Home,
            cut: false,
        }
    }

    /// The card's four files.
    fn the_card() -> DriveLargest {
        let mut vm = file(
            "/home/you/VMs/old-vm-disk.qcow2",
            63 * GB / 10,
            Group::Archives,
            Age::Old,
        );
        vm.changed = NOV;
        let mut iso = file(
            "/home/you/Downloads/linux-installer.iso",
            41 * GB / 10,
            Group::Archives,
            Age::Middle,
        );
        iso.changed = APR;
        let zip = file(
            "/home/you/Documents/Backups/photos-backup.zip",
            3 * GB,
            Group::Archives,
            Age::Old,
        );
        let tar = file(
            "/home/you/Downloads/old-course-files.tar.gz",
            11 * GB / 10,
            Group::Archives,
            Age::Middle,
        );
        list(vec![tar, zip, iso, vm])
    }

    fn view_of(largest: &Largest, data: &DriveLargest) -> LargestView {
        largest.view("a", Source::Ready(data), &Utc, "15:40")
    }

    fn sizes(files: &[&BigFile]) -> Vec<u64> {
        files.iter().map(|file| file.bytes).collect()
    }

    // ---- which files ----

    #[test]
    fn the_lists_of_the_chosen_type_and_age_are_put_together_largest_first() {
        let mut files = Vec::new();
        for number in 1..=60 {
            files.push(file(
                &format!("/v/{number}"),
                number,
                Group::Videos,
                Age::Recent,
            ));
            files.push(file(
                &format!("/m/{number}"),
                1000 + number,
                Group::Music,
                Age::Old,
            ));
        }
        let all = pick(&files, TypeFilter::All, AgeFilter::Any);
        assert_eq!(all.len(), 50);
        assert_eq!(sizes(&all).first(), Some(&1060));
        assert_eq!(sizes(&all).last(), Some(&1011));
        let videos = pick(&files, TypeFilter::Videos, AgeFilter::Any);
        assert_eq!(sizes(&videos).first(), Some(&60));
        assert_eq!(sizes(&videos).last(), Some(&11));
    }

    #[test]
    fn ages_are_any_over_six_months_and_over_a_year() {
        let files = vec![
            file("/recent", 3, Group::Other, Age::Recent),
            file("/middle", 2, Group::Other, Age::Middle),
            file("/old", 1, Group::Other, Age::Old),
        ];
        let names = |age| -> Vec<Vec<u8>> {
            pick(&files, TypeFilter::All, age)
                .iter()
                .map(|f| f.path.clone())
                .collect()
        };
        assert_eq!(names(AgeFilter::Any).len(), 3);
        assert_eq!(
            names(AgeFilter::OverSixMonths),
            [b"/middle".to_vec(), b"/old".to_vec()]
        );
        assert_eq!(names(AgeFilter::OverAYear), [b"/old".to_vec()]);
    }

    #[test]
    fn equal_sizes_are_ordered_by_path_bytes() {
        let files = vec![
            file("/b", 5, Group::Other, Age::Recent),
            file("/a", 5, Group::Other, Age::Recent),
        ];
        let paths: Vec<Vec<u8>> = pick(&files, TypeFilter::All, AgeFilter::Any)
            .iter()
            .map(|f| f.path.clone())
            .collect();
        assert_eq!(paths, [b"/a".to_vec(), b"/b".to_vec()]);
    }

    // ---- words ----

    #[test]
    fn the_summary_says_how_many_how_much_and_where() {
        let largest = Largest::new();
        let view = view_of(&largest, &the_card());
        assert_eq!(
            view.summary,
            "4 files \u{b7} 15 GB \u{b7} in your home folder"
        );
        assert_eq!(view.scan_note, "From the scan at 15:40.");
        let mut drive = the_card();
        drive.place = LargestPlace::Drive;
        assert!(view_of(&largest, &drive).summary.ends_with("on this drive"));
        let one = list(vec![file("/a.mp4", GB, Group::Videos, Age::Recent)]);
        assert!(
            view_of(&largest, &one)
                .summary
                .starts_with("1 file \u{b7} ")
        );
    }

    #[test]
    fn a_scan_time_that_is_not_known_leaves_the_note_out() {
        let view = Largest::new().view("a", Source::Ready(&the_card()), &Utc, "");
        assert_eq!(view.scan_note, "");
    }

    #[test]
    fn a_cut_scan_says_the_list_may_be_incomplete_and_the_size_is_at_least() {
        let mut data = the_card();
        data.cut = true;
        let view = view_of(&Largest::new(), &data);
        assert_eq!(
            view.cut_note,
            "The scan didn't finish, so this list may be incomplete."
        );
        assert!(view.summary.contains("at least 15 GB"), "{}", view.summary);
    }

    #[test]
    fn before_a_finished_scan_it_says_so_and_shows_no_filters() {
        let view = Largest::new().view("a", Source::Waiting, &Utc, "");
        let card = view.card.unwrap();
        assert_eq!(
            card.title,
            "Largest files appear when the scan has finished."
        );
        assert_eq!(card.button, None);
        assert!(!view.filters);
        assert!(view.rows.is_empty());
    }

    #[test]
    fn a_drive_that_is_not_scanned_says_to_scan_it_and_offers_the_scan() {
        let view = Largest::new().view("a", Source::NotScanned, &Utc, "");
        let card = view.card.unwrap();
        assert_eq!(
            card.title,
            "Scan this drive first to see its largest files."
        );
        assert_eq!(card.button.as_deref(), Some("Scan"));
        assert!(card.scan);
        assert!(!view.filters && view.rows.is_empty());
    }

    #[test]
    fn a_drive_whose_old_scan_is_still_waited_for_says_so_with_no_button() {
        let card = Largest::new()
            .view("a", Source::StillWaiting, &Utc, "")
            .card
            .unwrap();
        assert_eq!(card.title, "Tidewise is still waiting for this drive.");
        assert_eq!(card.button, None);
        assert!(!card.scan);
    }

    #[test]
    fn a_full_list_says_it_holds_the_largest_and_not_how_many_match() {
        let files: Vec<BigFile> = (1..=50)
            .map(|n| file(&format!("/home/you/f{n}"), n * GB, Group::Other, Age::Old))
            .collect();
        let summary = view_of(&Largest::new(), &list(files)).summary;
        assert_eq!(
            summary,
            "The 50 largest files \u{b7} 1,275 GB \u{b7} in your home folder"
        );
        let mut files: Vec<BigFile> = (1..=49)
            .map(|n| file(&format!("/home/you/f{n}"), n * GB, Group::Other, Age::Old))
            .collect();
        assert!(
            view_of(&Largest::new(), &list(files.clone()))
                .summary
                .starts_with("49 files \u{b7} ")
        );
        files.truncate(1);
        assert!(
            view_of(&Largest::new(), &list(files))
                .summary
                .starts_with("1 file \u{b7} ")
        );
    }

    #[test]
    fn a_home_that_could_not_be_opened_says_why_and_lists_nothing() {
        let data = DriveLargest {
            files: Vec::new(),
            place: LargestPlace::HomeUnavailable,
            cut: false,
        };
        let card = view_of(&Largest::new(), &data).card.unwrap();
        assert_eq!(card.title, "Tidewise couldn't open your home folder");
        assert_eq!(card.button, None);
    }

    #[test]
    fn no_match_says_so_and_offers_to_clear_the_filters() {
        let mut largest = Largest::new();
        largest.choose_type(1, Source::Ready(&the_card())); // Videos
        let view = view_of(&largest, &the_card());
        let card = view.card.unwrap();
        assert_eq!(card.title, "No files like that. Try another type or age.");
        assert_eq!(card.button.as_deref(), Some("Clear filters"));
        assert!(view.rows.is_empty());
        assert!(view.filters);
        largest.clear_filters();
        let view = view_of(&largest, &the_card());
        assert!(view.card.is_none());
        assert_eq!((view.type_current, view.age_current), (0, 0));
        assert_eq!(view.rows.len(), 4);
    }

    #[test]
    fn a_drive_with_no_files_has_nothing_to_clear() {
        let card = view_of(&Largest::new(), &list(Vec::new())).card.unwrap();
        assert_eq!(card.button, None);
    }

    #[test]
    fn the_filters_are_named_as_on_the_card() {
        let view = view_of(&Largest::new(), &the_card());
        assert_eq!(
            view.types,
            [
                "All",
                "Videos",
                "Pictures",
                "Music",
                "Archives and disk images",
                "Documents",
                "Other"
            ]
        );
        assert_eq!(
            view.ages,
            ["Any time", "Over 6 months ago", "Over 1 year ago"]
        );
    }

    #[test]
    fn no_word_on_the_screen_says_not_opened() {
        let mut largest = Largest::new();
        largest.click(0, Source::Ready(&the_card()));
        let view = view_of(&largest, &the_card());
        let mut words = vec![
            view.summary.clone(),
            view.scan_note.clone(),
            view.cut_note.clone(),
            view.bar.facts.clone(),
        ];
        words.extend(
            view.rows
                .iter()
                .flat_map(|row| [row.detail.clone(), row.label.clone()]),
        );
        assert!(words.iter().any(|w| w.contains("last changed")));
        assert!(
            words.iter().all(|w| !w.to_lowercase().contains("opened")),
            "{words:?}"
        );
    }

    // ---- the chips ----

    #[test]
    fn chips_fill_a_line_and_the_rest_goes_on_the_next() {
        let labels: Vec<String> = TypeFilter::ALL
            .iter()
            .map(|t| t.label().to_string())
            .collect();
        let wide = chip_lines(&labels, 2000.0);
        assert_eq!(wide, [(0, 7)]);
        let narrow = chip_lines(&labels, 500.0);
        assert!(narrow.len() > 1);
        assert_eq!(narrow.iter().map(|(_, count)| count).sum::<usize>(), 7);
        let mut next = 0;
        for (first, count) in &narrow {
            assert_eq!(*first, next);
            next += count;
        }
    }

    #[test]
    fn a_chip_wider_than_the_room_still_gets_a_line_of_its_own() {
        let labels = vec!["Archives and disk images".to_string(), "Other".to_string()];
        assert_eq!(chip_lines(&labels, 10.0), [(0, 1), (1, 1)]);
        assert_eq!(chip_lines(&[], 100.0), []);
    }

    // ---- rows ----

    #[test]
    fn a_row_names_the_file_its_folder_its_date_and_its_size() {
        let view = view_of(&Largest::new(), &the_card());
        let first = view.rows.first().unwrap();
        assert_eq!(first.name, "old-vm-disk.qcow2");
        assert_eq!(first.detail, "/home/you/VMs \u{b7} last changed 3 Nov 2025");
        assert_eq!(first.size, "6.3 GB");
        assert_eq!(first.kind, RowKind::File);
        assert!(!first.can_open);
        assert!((first.share - 1.0).abs() < f32::EPSILON);
        let last = view.rows.last().unwrap();
        assert!(last.share > 0.0 && last.share < 0.25, "{}", last.share);
        assert_eq!(
            view.rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            [
                "old-vm-disk.qcow2",
                "linux-installer.iso",
                "photos-backup.zip",
                "old-course-files.tar.gz"
            ]
        );
    }

    #[test]
    fn a_file_with_other_names_says_so() {
        let mut twin = file("/home/you/a.iso", GB, Group::Archives, Age::Old);
        twin.other_names = true;
        let view = view_of(&Largest::new(), &list(vec![twin]));
        assert!(
            view.rows[0].detail.ends_with("has other names"),
            "{}",
            view.rows[0].detail
        );
    }

    #[test]
    fn a_hostile_name_is_shown_safely_and_cannot_be_copied_as_text() {
        let mut bad = file("/home/you/a", GB, Group::Other, Age::Old);
        bad.path = b"/home/you/line\nbreak\xff.txt".to_vec();
        let data = list(vec![bad]);
        let mut largest = Largest::new();
        largest.click(0, Source::Ready(&data));
        let view = view_of(&largest, &data);
        assert!(!view.rows[0].name.contains('\n'));
        assert!(view.rows[0].name.contains('\u{fffd}'));
        assert!(!view.bar.can_copy);
        assert_eq!(
            view.bar.note,
            "This name has characters that can't be copied as text."
        );
    }

    #[test]
    fn a_hidden_character_may_be_copied_and_the_bar_warns() {
        let mut odd = file("/home/you/a", GB, Group::Other, Age::Old);
        odd.path = "/home/you/a\u{200b}b.txt".as_bytes().to_vec();
        let data = list(vec![odd]);
        let mut largest = Largest::new();
        largest.click(0, Source::Ready(&data));
        let bar = view_of(&largest, &data).bar;
        assert!(bar.can_copy);
        assert_eq!(bar.note, "This name contains hidden characters.");
    }

    // ---- selection and keys ----

    #[test]
    fn a_click_selects_by_path_and_never_moves_the_page() {
        let data = the_card();
        let mut largest = Largest::new();
        largest.scrolled(120.0, 400.0, 200.0);
        let before = view_of(&largest, &data).scroll_serial;
        largest.click(1, Source::Ready(&data));
        let view = view_of(&largest, &data);
        assert_eq!(
            largest.selected(),
            Some(b"/home/you/Downloads/linux-installer.iso".as_slice())
        );
        assert!(view.rows[1].selected && !view.rows[0].selected);
        assert_eq!(view.scroll_serial, before);
        assert_eq!(view.bar.name, "linux-installer.iso");
        assert_eq!(view.bar.path, "/home/you/Downloads/linux-installer.iso");
        assert_eq!(view.bar.facts, "4.1 GB \u{b7} last changed 11 Apr 2026");
        assert!(view.bar.can_copy);
    }

    #[test]
    fn the_keys_move_the_selection_and_enter_and_back_do_nothing() {
        let data = the_card();
        let mut largest = Largest::new();
        let source = Source::Ready(&data);
        largest.key(BrowseKey::Down, source);
        assert_eq!(
            view_of(&largest, &data)
                .rows
                .iter()
                .position(|r| r.selected),
            Some(0)
        );
        largest.key(BrowseKey::End, source);
        assert_eq!(
            view_of(&largest, &data)
                .rows
                .iter()
                .position(|r| r.selected),
            Some(3)
        );
        largest.key(BrowseKey::Up, source);
        assert_eq!(
            view_of(&largest, &data)
                .rows
                .iter()
                .position(|r| r.selected),
            Some(2)
        );
        largest.key(BrowseKey::Home, source);
        assert_eq!(
            view_of(&largest, &data)
                .rows
                .iter()
                .position(|r| r.selected),
            Some(0)
        );
        for key in [BrowseKey::Open, BrowseKey::Back] {
            largest.key(key, source);
            assert_eq!(
                view_of(&largest, &data)
                    .rows
                    .iter()
                    .position(|r| r.selected),
                Some(0)
            );
        }
    }

    #[test]
    fn a_key_move_keeps_the_row_in_view_counting_the_height_above_the_list() {
        let data = the_card();
        let mut largest = Largest::new();
        // 300 px visible, the first row starts 200 px down the page: row 3 ends at 200 + 4 * 52 = 408.
        largest.scrolled(0.0, 300.0, 200.0);
        largest.key(BrowseKey::End, Source::Ready(&data));
        let view = view_of(&largest, &data);
        assert!((view.scroll - 108.0).abs() < 0.01, "{}", view.scroll);
        assert!(view.scroll_serial > 1);
    }

    #[test]
    fn the_selection_stays_through_a_filter_and_returns_with_the_row() {
        let data = the_card();
        let mut largest = Largest::new();
        largest.click(0, Source::Ready(&data));
        largest.choose_age(2, Source::Ready(&the_card())); // Over 1 year: the VM and the zip
        assert_eq!(
            view_of(&largest, &data)
                .rows
                .iter()
                .filter(|r| r.selected)
                .count(),
            1
        );
        largest.choose_type(2, Source::Ready(&the_card())); // Pictures: nothing
        let view = view_of(&largest, &data);
        assert!(view.rows.is_empty());
        assert!(!view.bar.selected);
        largest.clear_filters();
        assert_eq!(
            view_of(&largest, &data)
                .rows
                .iter()
                .position(|r| r.selected),
            Some(0)
        );
    }

    #[test]
    fn another_scan_or_drive_clears_the_selection_but_not_the_filters() {
        let data = the_card();
        let mut largest = Largest::new();
        largest.follow("drive-a@15:40");
        largest.choose_age(1, Source::Ready(&the_card()));
        largest.click(0, Source::Ready(&data));
        largest.follow("drive-a@15:40");
        assert!(largest.selected().is_some());
        largest.follow("drive-a@16:05");
        assert!(largest.selected().is_none());
        let view = largest.view("drive-a@16:05", Source::Ready(&data), &Utc, "16:05");
        assert_eq!(view.age_current, 1);
        // A view for a scan the selection does not belong to shows nothing selected.
        largest.follow("drive-a@16:05");
        largest.click(0, Source::Ready(&data));
        let other = largest.view("drive-b@16:10", Source::Ready(&data), &Utc, "16:10");
        assert!(other.rows.iter().all(|row| !row.selected));
    }
}
