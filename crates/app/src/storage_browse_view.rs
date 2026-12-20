//! The words of the browsing screen in Storage (WBS 9.2b, decision 0023): what a row says, the line under the list, the
//! actions bar, the path at the top and how it shortens. No Slint types, no clock: dates take the time zone as an
//! argument, so the tests use fixed ones and the window uses `chrono::Local`.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use chrono::{Datelike, TimeZone, Timelike};
use tidewise_core::disk_scan::{FileKind, kind_of};
use tidewise_core::folder_entries::{Access, Entry, Kind, More, Size};
use tidewise_core::folder_places::Place;
use tidewise_core::folder_read::Listing;
use tidewise_core::shown_text::show;

use crate::clean_view::{count, counted};
use crate::storage_size::storage_size;

/// What a row's icon shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Folder,
    File,
    Link,
    /// A folder the person may not open.
    Locked,
    /// Another drive of the computer: it opens on its own.
    Drive,
    /// A place not on a disk, boot files, a place Tidewise does not read.
    Special,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// One line; control characters, bad bytes and hidden marks are U+FFFD.
    pub name: String,
    pub detail: String,
    /// Empty while a folder is measured.
    pub size: String,
    /// 0 to 1: this row's share of the largest sized row, for the bar.
    pub share: f32,
    pub kind: RowKind,
    /// Shows the arrow and opens on double-click and Enter.
    pub can_open: bool,
    pub selected: bool,
    /// What a screen reader says.
    pub label: String,
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "14 Jun 2026" in `zone`; empty for a time no calendar has. Each date uses its own offset, so a zone with daylight
/// saving gives the right day in summer and in winter.
pub fn date_in<Tz: TimeZone>(zone: &Tz, seconds: i64) -> String {
    let Some(time) = zone.timestamp_opt(seconds, 0).single() else {
        return String::new();
    };
    let month = usize::try_from(time.month0())
        .ok()
        .and_then(|index| MONTHS.get(index));
    month.map_or_else(String::new, |month| {
        format!("{} {month} {}", time.day(), time.year())
    })
}

/// "15:40" in `zone`.
pub fn clock_in<Tz: TimeZone>(zone: &Tz, seconds: i64) -> String {
    zone.timestamp_opt(seconds, 0)
        .single()
        .map_or_else(String::new, |time| {
            format!("{:02}:{:02}", time.hour(), time.minute())
        })
}

/// A short word for what a file is, from its extension: "Video", "Picture", ... ("File" when unknown). The table of
/// extensions is `tidewise_scan::kind_of`, the one Largest files uses too.
pub fn file_kind(name: &[u8]) -> &'static str {
    match kind_of(name) {
        FileKind::Video => "Video",
        FileKind::Audio => "Audio",
        FileKind::Picture => "Picture",
        FileKind::Document => "Document",
        FileKind::Archive => "Archive",
        FileKind::DiskImage => "Disk image",
        FileKind::Other => "File",
    }
}

/// "1 item", "1,234 items".
fn items(number: u64) -> String {
    counted(number, "item", "items")
}

/// How a size is written: "at least" when it is only part of the total.
pub(crate) fn figure(bytes: u64, at_least: bool) -> String {
    if at_least {
        format!("at least {}", storage_size(bytes))
    } else {
        storage_size(bytes)
    }
}

fn plain_text(bytes: &[u8]) -> String {
    show(bytes).text
}

/// What a folder or a place says under its name, and what its row looks like.
fn look_of(entry: &Entry) -> (RowKind, String, bool) {
    if entry.kind == Kind::Folder {
        match &entry.place {
            Place::Plain => {}
            Place::SameFiles(path) => {
                let words = format!("Same files as {}", plain_text(path.as_os_str().as_bytes()));
                return (RowKind::Special, words, true);
            }
            Place::AnotherDrive(_) => {
                let words = "Another drive: opens it on its own".to_string();
                return (RowKind::Drive, words, true);
            }
            Place::NotOnDisk => {
                return (RowKind::Special, "Not stored on a disk".to_string(), false);
            }
            Place::BootFiles => {
                let words = "Boot files, on their own partition".to_string();
                return (RowKind::Special, words, false);
            }
            Place::LeftOut(kind) => {
                let words = format!("Tidewise doesn't read this kind of place ({kind})");
                return (RowKind::Special, words, false);
            }
        }
        let locked = match entry.access {
            Access::Open => None,
            Access::Administrator => Some("Only an administrator can read this"),
            Access::Owner => Some("Only its owner can read this"),
        };
        if let Some(words) = locked {
            return (RowKind::Locked, words.to_string(), false);
        }
        let words = match (entry.size, entry.items) {
            (Size::Measuring, _) => "Measuring\u{2026}".to_string(),
            (_, Some(number)) => items(number),
            _ => String::new(),
        };
        return (RowKind::Folder, words, true);
    }
    match &entry.kind {
        Kind::Link(target) => (
            RowKind::Link,
            format!("Link to {}", plain_text(target)),
            false,
        ),
        Kind::File => (RowKind::File, String::new(), false),
        _ => (RowKind::File, "Special file".to_string(), false),
    }
}

/// A row's bar: its share of the largest row shown (0 to 1).
pub fn share_of(bytes: u64, largest: u64) -> f32 {
    if largest == 0 {
        0.0
    } else {
        (bytes as f64 / largest as f64) as f32
    }
}

/// What a screen reader says for a row: "name, kind, size, selected".
pub fn row_label(name: &str, word: &str, spoken: &str, selected: bool) -> String {
    let mut label = format!("{name}, {word}");
    if !spoken.is_empty() {
        label.push_str(", ");
        label.push_str(spoken);
    }
    if selected {
        label.push_str(", selected");
    }
    label
}

/// The rows of a list, the selected one marked, each bar sized against the largest sized row.
pub fn rows_of<Tz: TimeZone>(entries: &[Entry], selected: Option<&[u8]>, zone: &Tz) -> Vec<Row> {
    let largest = entries
        .iter()
        .filter_map(|entry| match entry.size {
            Size::Known { bytes, .. } => Some(bytes),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    entries
        .iter()
        .map(|entry| {
            let (kind, mut detail, can_open) = look_of(entry);
            if entry.kind == Kind::File || entry.kind == Kind::Other {
                let date = entry
                    .changed
                    .map(|seconds| date_in(zone, seconds))
                    .unwrap_or_default();
                let what = if entry.kind == Kind::File {
                    file_kind(&entry.name).to_string()
                } else {
                    detail.clone()
                };
                detail = if date.is_empty() {
                    what
                } else {
                    format!("{what} \u{b7} last changed {date}")
                };
            }
            let (size, share, spoken) = match entry.size {
                Size::Known { bytes, at_least } => {
                    let size = figure(bytes, at_least);
                    (size.clone(), share_of(bytes, largest), size)
                }
                Size::Measuring => (String::new(), 0.0, "measuring".to_string()),
                Size::Unknown => ("\u{2013}".to_string(), 0.0, String::new()),
            };
            let name = plain_text(&entry.name);
            let is_selected = selected == Some(entry.name.as_slice());
            let word = match kind {
                RowKind::Folder => "folder",
                RowKind::File => "file",
                RowKind::Link => "link",
                RowKind::Locked => "locked folder",
                RowKind::Drive => "drive",
                RowKind::Special => "place",
            };
            let label = row_label(&name, word, &spoken, is_selected);
            Row {
                name,
                detail,
                size,
                share,
                kind,
                can_open,
                selected: is_selected,
                label,
            }
        })
        .collect()
}

/// "and 500 smaller items · 1.2 GB" or "and 500 more items".
pub fn more_line(more: &More) -> String {
    let words = if more.count == 1 { "item" } else { "items" };
    let how = if more.smaller { "smaller" } else { "more" };
    let mut line = format!("and {} {how} {words}", count(more.count as u64));
    if more.smaller && more.bytes > 0 {
        line.push_str(" \u{b7} ");
        line.push_str(&storage_size(more.bytes));
    }
    line
}

/// "61 GB · 38 items · largest first".
pub fn summary(listing: &Listing) -> String {
    let size = figure(listing.bytes, listing.measuring || listing.partial);
    let number = listing.entries as u64;
    let things = if listing.cut {
        format!("more than {} items", count(number))
    } else {
        items(number)
    };
    format!("{size} \u{b7} {things} \u{b7} largest first")
}

/// The actions bar, always there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bar {
    pub selected: bool,
    /// What it says when nothing is selected, or when the selected item has gone.
    pub empty: String,
    pub name: String,
    pub path: String,
    pub facts: String,
    /// Why the path cannot be copied, or a warning that it holds hidden characters.
    pub note: String,
    pub can_copy: bool,
    /// The exact path Copy path puts on the clipboard.
    pub copy_text: String,
}

/// The bar when nothing is selected, or when the selected item has gone.
pub fn empty_bar(gone: bool) -> Bar {
    let empty = if gone {
        "That item isn't there any more."
    } else {
        "Select something to see what you can do with it"
    };
    Bar {
        empty: empty.to_string(),
        ..Bar::default()
    }
}

/// The bar of a selected item, from its whole path and its own name (both bytes: a name need not be text) and what
/// is known about it. The words for hidden characters and for a path that cannot be copied live here only, so
/// browsing and Largest files say the same.
pub fn bar_for(path: &[u8], name: &[u8], facts: &[String]) -> Bar {
    let shown = show(path);
    let note = if shown.copy.is_none() {
        "This name has characters that can't be copied as text."
    } else if shown.hidden || show(name).hidden {
        "This name contains hidden characters."
    } else {
        ""
    };
    Bar {
        selected: true,
        empty: String::new(),
        name: plain_text(name),
        path: shown.text,
        facts: facts.join(" \u{b7} "),
        note: note.to_string(),
        can_copy: shown.copy.is_some(),
        copy_text: shown.copy.unwrap_or_default(),
    }
}

pub fn bar_of<Tz: TimeZone>(folder: &Path, selected: Option<&Entry>, gone: bool, zone: &Tz) -> Bar {
    let Some(entry) = selected else {
        return empty_bar(gone);
    };
    let mut path = folder.as_os_str().as_bytes().to_vec();
    if path != b"/" {
        path.push(b'/');
    }
    path.extend_from_slice(&entry.name);
    let mut facts = Vec::new();
    match entry.size {
        Size::Known { bytes, at_least } => facts.push(figure(bytes, at_least)),
        Size::Measuring => facts.push("Measuring\u{2026}".to_string()),
        Size::Unknown => {}
    }
    if entry.kind == Kind::Folder
        && let Some(number) = entry.items
    {
        facts.push(items(number));
    }
    if let Some(seconds) = entry.changed {
        let date = date_in(zone, seconds);
        if !date.is_empty() {
            facts.push(format!("last changed {date}"));
        }
    }
    bar_for(&path, &entry.name, &facts)
}

/// A part of the path at the top: the drive, then each folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub text: String,
    /// 0 is the drive, 1 the first folder below it, and so on.
    pub depth: usize,
}

/// The drive's name and the folders from `base` down to `folder`.
pub fn crumbs(drive: &str, base: &Path, folder: &Path) -> Vec<Crumb> {
    let below = folder.strip_prefix(base).unwrap_or(folder);
    let mut parts = vec![Crumb {
        text: drive.to_string(),
        depth: 0,
    }];
    for part in below.components() {
        if let Component::Normal(name) = part {
            parts.push(Crumb {
                text: plain_text(name.as_bytes()),
                depth: parts.len(),
            });
        }
    }
    parts
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub text: String,
    /// The depth it opens; `None` for the last part, which is where the person is.
    pub opens: Option<usize>,
}

/// At most `room` characters: the rest is replaced by "…".
fn elide(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_string();
    }
    let kept: String = text.chars().take(room.saturating_sub(1)).collect();
    format!("{kept}\u{2026}")
}

/// The path shortened in the middle to about `chars` characters: the first part, "…" and the last parts that fit.
pub fn shorten(parts: &[Crumb], chars: usize) -> Vec<Shown> {
    let length = |part: &Crumb| part.text.chars().count();
    let opens_last = |index: usize, part: &Crumb| (index + 1 < parts.len()).then_some(part.depth);
    let whole: usize = parts
        .iter()
        .map(|part| length(part) + 3)
        .sum::<usize>()
        .saturating_sub(3);
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return Vec::new();
    };
    if parts.len() == 1 {
        return vec![Shown {
            text: elide(&first.text, chars.max(1)),
            opens: None,
        }];
    }
    if whole <= chars {
        return parts
            .iter()
            .enumerate()
            .map(|(index, part)| Shown {
                text: part.text.clone(),
                opens: opens_last(index, part),
            })
            .collect();
    }
    // The first part, then "…", then what fits of the end. A part costs its length and the separator.
    let after_first = chars.saturating_sub(length(first) + 3);
    let budget_with_dots = after_first.saturating_sub(1 + 3);
    // Where the kept end of the path starts: the last part always stays (cut when it is longer than the room), and
    // the parts before it are added while they fit.
    let kept_from = |budget: usize| {
        let mut from = parts.len().saturating_sub(1);
        let mut used = length(last).min(budget);
        for (index, part) in parts.iter().enumerate().skip(1).rev().skip(1) {
            let cost = length(part) + 3;
            if used + cost > budget {
                break;
            }
            used += cost;
            from = index;
        }
        from
    };
    let from = kept_from(budget_with_dots);
    let dots = from > 1;
    let budget = if dots { budget_with_dots } else { after_first };
    let from = if dots { from } else { kept_from(after_first) };
    let mut shown = vec![Shown {
        text: first.text.clone(),
        opens: Some(first.depth),
    }];
    if dots {
        shown.push(Shown {
            text: "\u{2026}".to_string(),
            opens: parts.get(from).map(|part| part.depth.saturating_sub(1)),
        });
    }
    for (index, part) in parts.iter().enumerate().skip(from.max(1)) {
        let text = if part.depth == last.depth {
            elide(&part.text, budget.max(1))
        } else {
            part.text.clone()
        };
        shown.push(Shown {
            text,
            opens: opens_last(index, part),
        });
    }
    shown
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Offset, Utc};
    use tidewise_core::folder_entries::{Access, Chosen, Kind, Size};
    use tidewise_core::folder_places::Place;

    use super::*;

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    // 2026-06-14 12:00:00 UTC
    const JUNE: i64 = 1_781_438_400;

    fn entry(name: &str, kind: Kind, size: Size) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind,
            size,
            items: None,
            changed: Some(JUNE),
            place: Place::Plain,
            access: Access::Open,
            from_scan: false,
        }
    }

    fn known(bytes: u64) -> Size {
        Size::Known {
            bytes,
            at_least: false,
        }
    }

    fn file(name: &str, bytes: u64) -> Entry {
        entry(name, Kind::File, known(bytes))
    }

    fn folder(name: &str, bytes: u64, items: u64) -> Entry {
        let mut folder = entry(name, Kind::Folder, known(bytes));
        folder.items = Some(items);
        folder
    }

    /// A zone with daylight saving: UTC+1, and UTC+2 from 1 March to 1 November (by the UTC instant).
    #[derive(Clone, Copy)]
    struct Summer;

    #[derive(Clone, Copy, Debug)]
    struct Hours(i32);

    impl Offset for Hours {
        fn fix(&self) -> FixedOffset {
            FixedOffset::east_opt(self.0 * 3600).unwrap()
        }
    }

    impl std::fmt::Display for Hours {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "UTC{:+}", self.0)
        }
    }

    impl TimeZone for Summer {
        type Offset = Hours;
        fn from_offset(_: &Hours) -> Self {
            Summer
        }
        fn offset_from_local_date(&self, _: &chrono::NaiveDate) -> chrono::LocalResult<Hours> {
            chrono::LocalResult::Single(Hours(1))
        }
        fn offset_from_local_datetime(
            &self,
            local: &chrono::NaiveDateTime,
        ) -> chrono::LocalResult<Hours> {
            chrono::LocalResult::Single(self.offset_from_utc_datetime(local))
        }
        fn offset_from_utc_date(&self, date: &chrono::NaiveDate) -> Hours {
            self.offset_from_utc_datetime(&date.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> Hours {
            use chrono::Datelike;
            let summer = (3..=10).contains(&utc.month());
            Hours(if summer { 2 } else { 1 })
        }
    }

    #[test]
    fn a_date_is_day_month_year_in_the_zone_it_is_asked_for() {
        assert_eq!(date_in(&utc(), JUNE), "14 Jun 2026");
        assert_eq!(clock_in(&utc(), JUNE), "12:00");
        let east = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        assert_eq!(clock_in(&east, JUNE), "17:30");
        // 22:30 UTC on 14 June is already the 15th in a zone that is two hours ahead.
        let late = JUNE + 10 * 3600 + 1800;
        assert_eq!(date_in(&utc(), late), "14 Jun 2026");
        assert_eq!(
            date_in(&FixedOffset::east_opt(2 * 3600).unwrap(), late),
            "15 Jun 2026"
        );
    }

    #[test]
    fn each_date_uses_the_offset_of_its_own_day() {
        // 22:30 UTC: summer time (+2) makes it the next day, winter time (+1) does not.
        let summer = JUNE + 10 * 3600 + 1800;
        let winter = 1_768_429_800; // 2026-01-14 22:30:00 UTC
        assert_eq!(date_in(&Summer, summer), "15 Jun 2026");
        assert_eq!(date_in(&Summer, winter), "14 Jan 2026");
        assert_eq!(clock_in(&Summer, summer), "00:30");
        assert_eq!(clock_in(&Summer, winter), "23:30");
        let _ = Utc;
    }

    #[test]
    fn a_time_no_calendar_has_is_empty() {
        assert_eq!(date_in(&utc(), i64::MAX), "");
    }

    #[test]
    fn a_file_kind_comes_from_its_extension_and_is_never_a_guess_about_content() {
        for (name, kind) in [
            ("a.mp4", "Video"),
            ("A.MKV", "Video"),
            ("song.flac", "Audio"),
            ("p.JPG", "Picture"),
            ("notes.pdf", "Document"),
            ("x.tar.gz", "Archive"),
            ("disk.iso", "Disk image"),
            ("Makefile", "File"),
            (".hidden", "File"),
            ("weird.", "File"),
        ] {
            assert_eq!(file_kind(name.as_bytes()), kind, "{name}");
        }
        assert_eq!(file_kind(b"bad\xff.mp4"), "Video");
        assert_eq!(file_kind(b"bad.\xff"), "File");
    }

    #[test]
    fn a_file_row_says_its_kind_and_when_it_changed() {
        let rows = rows_of(&[file("Recording.mp4", 12_000_000_000)], None, &utc());
        let row = &rows[0];
        assert_eq!(row.name, "Recording.mp4");
        assert_eq!(row.detail, "Video · last changed 14 Jun 2026");
        assert_eq!(row.size, "12 GB");
        assert_eq!(row.kind, RowKind::File);
        assert!(!row.can_open && !row.selected);
        assert_eq!(row.label, "Recording.mp4, file, 12 GB");
    }

    #[test]
    fn a_folder_row_counts_its_items_and_opens() {
        let rows = rows_of(
            &[folder("Lectures", 31_000_000_000, 412), folder("One", 5, 1)],
            Some(b"One"),
            &utc(),
        );
        assert_eq!(rows[0].detail, "412 items");
        assert_eq!(rows[1].detail, "1 item");
        assert!(rows[0].can_open && rows[1].can_open);
        assert_eq!(rows[0].kind, RowKind::Folder);
        assert_eq!(rows[1].label, "One, folder, less than 1 MB, selected");
    }

    #[test]
    fn the_bar_of_a_row_is_its_share_of_the_largest() {
        let rows = rows_of(
            &[file("a", 4_000_000), file("b", 1_000_000), file("c", 0)],
            None,
            &utc(),
        );
        assert!((rows[0].share - 1.0).abs() < 1e-6);
        assert!((rows[1].share - 0.25).abs() < 1e-6);
        assert!(rows[2].share.abs() < 1e-6);
    }

    #[test]
    fn a_folder_being_measured_has_no_size_yet_and_says_so() {
        let mut measuring = entry("Big", Kind::Folder, Size::Measuring);
        measuring.items = None;
        let rows = rows_of(&[measuring], None, &utc());
        assert_eq!(rows[0].size, "");
        assert_eq!(rows[0].detail, "Measuring\u{2026}");
        assert!(rows[0].label.ends_with("measuring"), "{}", rows[0].label);
        assert!(rows[0].can_open);
    }

    #[test]
    fn a_size_that_is_only_part_of_the_total_says_at_least() {
        let cut = entry(
            "Cut",
            Kind::Folder,
            Size::Known {
                bytes: 3_000_000_000,
                at_least: true,
            },
        );
        assert_eq!(rows_of(&[cut], None, &utc())[0].size, "at least 3.0 GB");
    }

    #[test]
    fn links_locks_and_special_places_say_what_they_are() {
        let link = entry(
            "current",
            Kind::Link(b"/usr/lib/\n\xff".to_vec()),
            Size::Unknown,
        );
        let rows = rows_of(&[link], None, &utc());
        assert_eq!(rows[0].detail, "Link to /usr/lib/\u{FFFD}\u{FFFD}");
        assert_eq!(rows[0].size, "\u{2013}");
        assert!(!rows[0].can_open);
        assert_eq!(rows[0].kind, RowKind::Link);

        let mut locked = entry("lost+found", Kind::Folder, Size::Unknown);
        locked.access = Access::Administrator;
        let mut mine = entry("private", Kind::Folder, Size::Unknown);
        mine.access = Access::Owner;
        let rows = rows_of(&[locked, mine], None, &utc());
        assert_eq!(rows[0].detail, "Only an administrator can read this");
        assert_eq!(rows[1].detail, "Only its owner can read this");
        assert_eq!(rows[0].kind, RowKind::Locked);
        assert!(!rows[0].can_open && !rows[1].can_open);

        let special = |place| {
            let mut one = entry("x", Kind::Folder, Size::Unknown);
            one.place = place;
            rows_of(&[one], None, &utc()).remove(0)
        };
        let same = special(Place::SameFiles("/home".into()));
        assert_eq!(same.detail, "Same files as /home");
        assert!(same.can_open);
        let drive = special(Place::AnotherDrive(
            tidewise_core::drives::DriveKey::Source("/dev/sdb1".into()),
        ));
        assert_eq!(drive.detail, "Another drive: opens it on its own");
        assert!(drive.can_open);
        let proc = special(Place::NotOnDisk);
        assert_eq!(proc.detail, "Not stored on a disk");
        assert!(!proc.can_open);
        assert_eq!(proc.kind, RowKind::Special);
        let boot = special(Place::BootFiles);
        assert_eq!(boot.detail, "Boot files, on their own partition");
        assert!(!boot.can_open);
        let left = special(Place::LeftOut("nfs4".into()));
        assert_eq!(
            left.detail,
            "Tidewise doesn't read this kind of place (nfs4)"
        );
    }

    #[test]
    fn names_with_control_characters_bad_bytes_and_hidden_marks_are_shown_safely_on_one_line() {
        let rows = rows_of(
            &[file("a\nb", 1), file("c\u{202E}d", 1), {
                let mut bad = file("x", 1);
                bad.name = b"bad\xff".to_vec();
                bad
            }],
            None,
            &utc(),
        );
        assert_eq!(rows[0].name, "a\u{FFFD}b");
        assert_eq!(rows[1].name, "c\u{FFFD}d");
        assert_eq!(rows[2].name, "bad\u{FFFD}");
        assert!(rows.iter().all(|row| !row.label.contains('\n')));
    }

    #[test]
    fn what_did_not_fit_is_one_line() {
        assert_eq!(
            more_line(&More {
                count: 1_234,
                bytes: 2_000_000_000,
                smaller: true
            }),
            "and 1,234 smaller items \u{b7} 2.0 GB"
        );
        assert_eq!(
            more_line(&More {
                count: 1,
                bytes: 0,
                smaller: true
            }),
            "and 1 smaller item"
        );
        assert_eq!(
            more_line(&More {
                count: 500,
                bytes: 0,
                smaller: false
            }),
            "and 500 more items"
        );
    }

    fn listing(entries: usize, bytes: u64, measuring: bool, cut: bool) -> Listing {
        Listing {
            chosen: Chosen {
                entries: Vec::new(),
                more: None,
            },
            entries,
            bytes,
            measuring,
            from_scan: false,
            cut,
            pinned_gone: false,
            partial: false,
        }
    }

    #[test]
    fn the_summary_has_the_size_the_items_and_the_order() {
        assert_eq!(
            summary(&listing(38, 61_000_000_000, false, false)),
            "61 GB \u{b7} 38 items \u{b7} largest first"
        );
        assert_eq!(
            summary(&listing(1, 5_000_000, false, false)),
            "5.0 MB \u{b7} 1 item \u{b7} largest first"
        );
        assert_eq!(
            summary(&listing(38, 61_000_000_000, true, false)),
            "at least 61 GB \u{b7} 38 items \u{b7} largest first"
        );
        assert_eq!(
            summary(&listing(500_000, 1, false, true)),
            "less than 1 MB \u{b7} more than 500,000 items \u{b7} largest first"
        );
    }

    #[test]
    fn nothing_selected_says_what_to_do() {
        let bar = bar_of(Path::new("/home/you"), None, false, &utc());
        assert!(!bar.selected);
        assert_eq!(bar.empty, "Select something to see what you can do with it");
        assert!(!bar.can_copy);
    }

    #[test]
    fn a_selected_item_that_is_gone_says_so() {
        let bar = bar_of(Path::new("/home/you"), None, true, &utc());
        assert_eq!(bar.empty, "That item isn't there any more.");
    }

    #[test]
    fn a_selected_item_shows_its_whole_name_path_size_and_date_and_copies_the_exact_path() {
        let long = "R".repeat(200);
        let item = file(&format!("{long}.mp4"), 12_000_000_000);
        let bar = bar_of(Path::new("/home/you/Videos"), Some(&item), false, &utc());
        assert!(bar.selected);
        assert_eq!(bar.name, format!("{long}.mp4"));
        assert_eq!(bar.path, format!("/home/you/Videos/{long}.mp4"));
        assert_eq!(bar.facts, "12 GB \u{b7} last changed 14 Jun 2026");
        assert!(bar.can_copy);
        assert_eq!(bar.copy_text, format!("/home/you/Videos/{long}.mp4"));
        assert_eq!(bar.note, "");
    }

    #[test]
    fn a_folder_adds_its_items_and_the_root_has_no_double_slash() {
        let item = folder("etc", 4_000_000, 30);
        let bar = bar_of(Path::new("/"), Some(&item), false, &utc());
        assert_eq!(bar.path, "/etc");
        assert_eq!(
            bar.facts,
            "4.0 MB \u{b7} 30 items \u{b7} last changed 14 Jun 2026"
        );
    }

    #[test]
    fn a_name_with_control_characters_or_bad_bytes_is_shown_safely_and_cannot_be_copied() {
        let item = file("a\nb", 1);
        let bar = bar_of(Path::new("/home/you"), Some(&item), false, &utc());
        assert_eq!(bar.name, "a\u{FFFD}b");
        assert_eq!(bar.path, "/home/you/a\u{FFFD}b");
        assert!(!bar.can_copy);
        assert_eq!(bar.copy_text, "");
        assert_eq!(
            bar.note,
            "This name has characters that can't be copied as text."
        );
        let mut bad = file("x", 1);
        bad.name = b"bad\xff".to_vec();
        let bar = bar_of(Path::new("/home/you"), Some(&bad), false, &utc());
        assert!(!bar.can_copy);
        assert!(bar.note.starts_with("This name has characters"));
    }

    #[test]
    fn hidden_characters_are_shown_as_replacements_the_path_may_still_be_copied_and_the_bar_says_so()
     {
        let item = file("report\u{202E}fdp.exe", 1);
        let bar = bar_of(Path::new("/home/you"), Some(&item), false, &utc());
        assert_eq!(bar.name, "report\u{FFFD}fdp.exe");
        assert!(bar.can_copy);
        assert_eq!(bar.copy_text, "/home/you/report\u{202E}fdp.exe");
        assert_eq!(bar.note, "This name contains hidden characters.");
        // The folder's own name counts too.
        let plain = file("a.txt", 1);
        let bar = bar_of(Path::new("/home/\u{200B}you"), Some(&plain), false, &utc());
        assert_eq!(bar.note, "This name contains hidden characters.");
        assert!(bar.can_copy);
    }

    #[test]
    fn the_path_at_the_top_is_the_drive_and_each_folder_below_its_top() {
        let parts = crumbs("System disk", Path::new("/"), Path::new("/home/you/Videos"));
        let words: Vec<_> = parts.iter().map(|part| part.text.as_str()).collect();
        assert_eq!(words, ["System disk", "home", "you", "Videos"]);
        assert_eq!(
            parts.iter().map(|part| part.depth).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        let usb = crumbs(
            "USB stick",
            Path::new("/run/media/you/USB"),
            Path::new("/run/media/you/USB/Photos"),
        );
        assert_eq!(usb.len(), 2);
        assert_eq!(usb[1].text, "Photos");
        assert_eq!(
            crumbs("System disk", Path::new("/"), Path::new("/")).len(),
            1
        );
        let odd = crumbs("D", Path::new("/"), Path::new("/a\nb"));
        assert_eq!(odd[1].text, "a\u{FFFD}b");
    }

    fn parts(names: &[&str]) -> Vec<Crumb> {
        names
            .iter()
            .enumerate()
            .map(|(depth, text)| Crumb {
                text: (*text).to_string(),
                depth,
            })
            .collect()
    }

    fn words(shown: &[Shown]) -> Vec<&str> {
        shown.iter().map(|part| part.text.as_str()).collect()
    }

    #[test]
    fn a_path_that_fits_is_shown_whole_and_only_the_last_part_is_not_a_button() {
        let shown = shorten(&parts(&["System disk", "home", "you"]), 60);
        assert_eq!(words(&shown), ["System disk", "home", "you"]);
        assert_eq!(
            shown.iter().map(|part| part.opens).collect::<Vec<_>>(),
            [Some(0), Some(1), None]
        );
    }

    #[test]
    fn a_long_path_shortens_in_the_middle_keeping_the_first_and_the_last_parts() {
        let all = parts(&[
            "System disk",
            "home",
            "you",
            "Documents",
            "Final year project",
            "Recordings and slides",
        ]);
        let shown = shorten(&all, 40);
        let texts = words(&shown);
        assert_eq!(texts[0], "System disk");
        assert_eq!(texts[1], "\u{2026}");
        assert_eq!(texts.last().copied(), Some("Recordings and slides"));
        assert!(texts.len() < all.len());
        // "…" opens the folder just above the first part that is shown after it.
        let first_after = all
            .iter()
            .position(|part| Some(part.text.as_str()) == texts.get(2).copied())
            .unwrap();
        assert_eq!(shown[1].opens, Some(first_after - 1));
        assert_eq!(shown.last().unwrap().opens, None);
    }

    #[test]
    fn twenty_folders_deep_still_shows_the_drive_the_dots_and_the_last_folder() {
        let names: Vec<String> = (0..20).map(|number| format!("level{number:02}")).collect();
        let mut all = vec!["Drive".to_string()];
        all.extend(names);
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        let shown = shorten(&parts(&refs), 50);
        let texts = words(&shown);
        assert_eq!(texts[0], "Drive");
        assert_eq!(texts[1], "\u{2026}");
        assert_eq!(texts.last().copied(), Some("level19"));
        let total: usize = texts.iter().map(|text| text.chars().count() + 3).sum();
        assert!(total <= 50 + 3, "{total}");
    }

    #[test]
    fn a_last_part_that_is_longer_than_the_room_is_cut_with_dots_at_its_end() {
        let all = parts(&["D", &"x".repeat(300)]);
        let shown = shorten(&all, 40);
        let last = shown.last().unwrap();
        assert!(
            last.text.chars().count() <= 40,
            "{}",
            last.text.chars().count()
        );
        assert!(last.text.ends_with('\u{2026}'));
        assert_eq!(last.opens, None);
    }

    #[test]
    fn a_single_part_is_shown_as_it_is() {
        let shown = shorten(&parts(&["System disk"]), 5);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].opens, None);
    }

    #[test]
    fn a_partial_list_says_at_least_in_its_summary() {
        let mut partial = listing(3, 5_000_000, false, false);
        partial.partial = true;
        assert_eq!(
            summary(&partial),
            "at least 5.0 MB \u{b7} 3 items \u{b7} largest first"
        );
    }

    #[test]
    fn a_row_that_opens_another_drive_is_a_drive_row() {
        let mut other = entry("backup", Kind::Folder, Size::Unknown);
        other.place =
            Place::AnotherDrive(tidewise_core::drives::DriveKey::Source("/dev/sdb1".into()));
        let rows = rows_of(&[other], None, &utc());
        assert_eq!(rows.first().map(|row| row.kind), Some(RowKind::Drive));
        assert!(rows.first().is_some_and(|row| row.label.contains("drive")));
    }
}
