//! What the Storage screen shows (WBS 9.2a, decision 0023): plain data the Slint window copies, and the pure
//! functions that make it: the bar's pixels, the legend, the group rows, the cards and the technical lines.
//! `storage_model` decides what is shown; the words and the numbers are made here. No Slint types.
//!
//! - **One part per group, then Not counted, Kept for the system, Available.** A part that is zero has no bar part,
//!   no legend entry and no row.
//! - **The bar is worked out in pixels** (`bar_widths`) so that the parts and the gaps between them fill the bar
//!   exactly. A tiny part is still drawn (2 px at least) and the pixels it gains are taken from the largest part.
//! - **"At least"** is said only by a group whose scan did not finish. After a cut scan Not counted has a striped
//!   part but no figure.

use tidewise_core::drive_groups::DriveGroups;
use tidewise_core::drive_scan::DriveReport;
use tidewise_core::drives::{Drive, LeftOut, Role, Space};

/// The gap between two parts of the bar, in logical pixels.
pub const GAP: u32 = 2;
/// The least a part that is not zero is drawn at.
pub const MIN_PART: u32 = 2;

/// What a button of the screen does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    ScanAgain,
    Stop,
    OpenCleanUp,
    Why,
    /// Closes the Why? card or the "Don't see a drive?" card.
    Close,
    ShowSystemDisk,
    Technical,
    DontSee,
}

/// Which colour a part of the bar, a legend square or a row has. The first three are the data colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    Indigo,
    Teal,
    Plum,
    /// Grey stripes.
    NotCounted,
    /// Solid light grey.
    Kept,
    /// White with an outline.
    Available,
    /// A neutral grey, while scanning.
    CountedSoFar,
    /// A lighter neutral grey, while scanning.
    StillLooking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarPart {
    pub colour: Colour,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegendItem {
    pub colour: Colour,
    pub name: String,
    /// Empty when there is no figure.
    pub size: String,
}

/// The bar, its legend and the one sentence a screen reader says for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bar {
    pub parts: Vec<BarPart>,
    pub legend: Vec<LegendItem>,
    pub words: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub colour: Colour,
    /// Empty when there is no figure.
    pub size: String,
    pub title: String,
    pub detail: String,
    pub button: Option<(Press, String)>,
}

/// A card: a notice, or the Why? and "Don't see a drive?" cards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Card {
    pub title: String,
    pub body: Vec<String>,
    pub primary: Option<(Press, String)>,
    pub secondary: Option<(Press, String)>,
    /// A text link beside the buttons.
    pub link: Option<(Press, String)>,
}

/// The pixel width of each part of a bar `width` wide. A part with no bytes gets 0 and no gap. The others share
/// `width` minus the gaps in proportion to their bytes, none under [`MIN_PART`]; what flooring and the minimums
/// change is taken from, or given to, the largest part, so that parts and gaps always fill the bar exactly.
pub fn bar_widths(_bytes: &[u64], _width: u32) -> Vec<u32> {
    Vec::new()
}

/// The bar of a finished (or stopped) scan.
pub fn done_bar(_groups: &DriveGroups, _space: Space) -> Bar {
    Bar::default()
}

/// The bar while a scan runs: no group colours, no percentage.
pub fn scanning_bar(_counted: u64, _space: Space) -> Bar {
    Bar::default()
}

/// The rows under the bar: one per group, then Not counted.
pub fn group_rows(_groups: &DriveGroups, _role: Role) -> Vec<RowView> {
    Vec::new()
}

/// The "Why?" card of Not counted. `unreadable` is how many folders only an administrator can read.
pub fn why_card(_not_counted: u64, _partial: bool, _unreadable: u64) -> Card {
    Card::default()
}

/// The note under the bar of a btrfs drive.
pub fn btrfs_note(_over: Option<u64>) -> String {
    String::new()
}

/// What a drive button says, for a screen reader.
pub fn drive_label(_drive: &Drive, _selected: bool) -> String {
    String::new()
}

/// What a drive button shows under its name.
pub fn drive_detail(_drive: &Drive) -> String {
    String::new()
}

/// The technical details: mounts, "same files as", refusals, reserved space, drives left out, exact bytes.
pub fn technical_lines(
    _drive: &Drive,
    _report: Option<&DriveReport>,
    _left_out: &[LeftOut],
) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::{Path, PathBuf};

    use tidewise_core::disk_scan::{Ended, MountId, Refused, Scan, Size};
    use tidewise_core::drive_groups::{Group, GroupKind};
    use tidewise_core::drive_scan::MountReport;
    use tidewise_core::drives::DriveKey;
    use tidewise_core::drives::LeftOutWhy;
    use tidewise_core::mountinfo::{Mount, MountDetails};
    use tidewise_core::scan_plan::SameFiles;

    use super::*;

    const GB: u64 = 1_000_000_000;

    fn space(used: u64, available: u64, reserved: u64) -> Space {
        Space {
            used,
            available,
            reserved,
        }
    }

    fn group(kind: GroupKind, gb: u64, at_least: bool) -> Group {
        Group {
            kind,
            bytes: gb * GB,
            at_least,
        }
    }

    /// The groups of the board's first picture, in the order the core gives them (caches first).
    fn board_groups() -> DriveGroups {
        DriveGroups {
            groups: vec![
                group(GroupKind::CachesLogsTrash, 21, false),
                group(GroupKind::YourFiles, 182, false),
                group(GroupKind::AppsAndSystem, 74, false),
            ],
            counted: 277 * GB,
            not_counted: Some(42 * GB),
            counted_over_used: None,
            partial: false,
        }
    }

    fn board_space() -> Space {
        space(319 * GB, 159 * GB, 24 * GB)
    }

    fn colours(bar: &Bar) -> Vec<Colour> {
        bar.parts.iter().map(|part| part.colour).collect()
    }

    fn legend(bar: &Bar) -> Vec<(String, String)> {
        bar.legend
            .iter()
            .map(|item| (item.name.clone(), item.size.clone()))
            .collect()
    }

    // ---- the bar's pixels ----

    #[test]
    fn six_parts_and_their_gaps_fill_784_and_1000_pixels_exactly() {
        // Three big parts and three tiny ones: 9 GB, 3 GB, 0.5 GB, then 3, 2 and 1 bytes.
        let bytes = [9 * GB, 3 * GB, GB / 2, 3, 2, 1];
        for width in [784, 1000] {
            let widths = bar_widths(&bytes, width);
            assert_eq!(widths.len(), 6);
            assert_eq!(widths.iter().sum::<u32>() + 5 * GAP, width, "at {width}");
            // The tiny parts are drawn at the least, and the largest part paid for them.
            assert_eq!(widths[3..], [MIN_PART; 3], "at {width}");
            assert!(widths[0] > widths[1] && widths[1] > widths[2]);
        }
    }

    #[test]
    fn the_big_parts_follow_their_share_within_a_pixel() {
        let widths = bar_widths(&[600, 300, 100], 1000);
        let room = 1000 - 2 * GAP;
        assert_eq!(widths.iter().sum::<u32>(), room);
        for (width, share) in widths.iter().zip([600, 300, 100]) {
            let exact = f64::from(room) * f64::from(share) / 1000.0;
            assert!(
                (f64::from(*width) - exact).abs() <= 1.0,
                "{width} for {exact}"
            );
        }
    }

    #[test]
    fn a_part_that_is_zero_has_no_width_and_no_gap() {
        let widths = bar_widths(&[500, 0, 500], 400);
        assert_eq!(widths, [199, 0, 199]);
        assert_eq!(bar_widths(&[0, 0], 400), [0, 0]);
        assert_eq!(bar_widths(&[], 400), Vec::<u32>::new());
        assert_eq!(bar_widths(&[7], 400), [400]);
    }

    #[test]
    fn many_tiny_parts_never_make_a_part_negative() {
        let widths = bar_widths(&[1_000_000, 1, 1, 1, 1], 20);
        assert!(widths.iter().all(|width| *width >= MIN_PART));
        // Too narrow to fit: the minimums win and the sum is what they need.
        let narrow = bar_widths(&[1, 1, 1], 5);
        assert_eq!(narrow, [MIN_PART; 3]);
    }

    // ---- the bar of a finished scan ----

    #[test]
    fn the_bar_has_one_part_per_group_then_not_counted_kept_and_available() {
        let bar = done_bar(&board_groups(), board_space());
        assert_eq!(
            colours(&bar),
            [
                Colour::Indigo,
                Colour::Teal,
                Colour::Plum,
                Colour::NotCounted,
                Colour::Kept,
                Colour::Available
            ]
        );
        let bytes: Vec<u64> = bar.parts.iter().map(|part| part.bytes).collect();
        assert_eq!(
            bytes,
            [182 * GB, 74 * GB, 21 * GB, 42 * GB, 24 * GB, 159 * GB]
        );
        let expected: Vec<(String, String)> = [
            ("Your files", "182 GB"),
            ("Apps and system", "74 GB"),
            ("Caches, logs and Trash", "21 GB"),
            ("Not counted", "42 GB"),
            ("Kept for the system", "24 GB"),
            ("Available", "159 GB"),
        ]
        .map(|(name, size)| (name.to_string(), size.to_string()))
        .to_vec();
        assert_eq!(legend(&bar), expected);
    }

    #[test]
    fn the_bar_reads_as_one_sentence() {
        let bar = done_bar(&board_groups(), board_space());
        assert_eq!(
            bar.words,
            "502 GB in all: Your files 182 GB, Apps and system 74 GB, Caches, logs and Trash 21 GB, \
             Not counted 42 GB, Kept for the system 24 GB, Available 159 GB."
        );
    }

    #[test]
    fn a_part_that_is_zero_has_no_legend_entry_either() {
        let mut groups = board_groups();
        groups
            .groups
            .retain(|g| g.kind != GroupKind::CachesLogsTrash);
        groups.not_counted = Some(0);
        let bar = done_bar(&groups, space(319 * GB, 159 * GB, 0));
        assert_eq!(
            colours(&bar),
            [Colour::Indigo, Colour::Teal, Colour::Available]
        );
        assert_eq!(bar.legend.len(), 3);
        assert!(!bar.words.contains("Kept"));
        assert!(!bar.words.contains("Not counted"));
    }

    #[test]
    fn only_a_group_that_was_cut_says_at_least() {
        let mut groups = board_groups();
        if let Some(apps) = groups
            .groups
            .iter_mut()
            .find(|g| g.kind == GroupKind::AppsAndSystem)
        {
            apps.at_least = true;
        }
        let bar = done_bar(&groups, board_space());
        let sizes: Vec<String> = bar.legend.iter().map(|item| item.size.clone()).collect();
        assert_eq!(sizes[0], "182 GB");
        assert_eq!(sizes[1], "at least 74 GB");
        assert_eq!(sizes[2], "21 GB");
        assert!(bar.words.contains("Apps and system at least 74 GB,"));
    }

    #[test]
    fn after_a_cut_scan_not_counted_is_a_striped_part_with_no_figure() {
        let mut groups = board_groups();
        groups.partial = true;
        let bar = done_bar(&groups, board_space());
        assert!(colours(&bar).contains(&Colour::NotCounted));
        let item = bar
            .legend
            .iter()
            .find(|item| item.name == "Not counted")
            .expect("a legend entry");
        assert_eq!(item.size, "");
        assert!(bar.words.contains("Not counted, Kept"));
        // The stripes are as wide as the space nobody looked at.
        let part = bar
            .parts
            .iter()
            .find(|part| part.colour == Colour::NotCounted)
            .expect("a part");
        assert_eq!(part.bytes, 42 * GB);
    }

    #[test]
    fn when_more_was_counted_than_is_used_the_groups_are_drawn_in_proportion_to_the_used_space() {
        let groups = DriveGroups {
            groups: vec![
                group(GroupKind::YourFiles, 200, false),
                group(GroupKind::AppsAndSystem, 130, false),
            ],
            counted: 330 * GB,
            not_counted: Some(0),
            counted_over_used: Some(30 * GB),
            partial: false,
        };
        let bar = done_bar(&groups, space(300 * GB, 100 * GB, 0));
        assert_eq!(
            colours(&bar),
            [Colour::Indigo, Colour::Teal, Colour::Available]
        );
        let drawn: u64 = bar.parts[..2].iter().map(|part| part.bytes).sum();
        assert_eq!(drawn, 300 * GB);
        let exact = 200 * GB * 300 / 330;
        assert!(bar.parts[0].bytes.abs_diff(exact) <= 1);
        // The legend still says what was really counted.
        assert_eq!(
            legend(&bar)[0],
            ("Your files".to_string(), "200 GB".to_string())
        );
        assert_eq!(legend(&bar)[1].1, "130 GB");
    }

    #[test]
    fn a_drive_with_no_groups_is_only_not_counted_and_available() {
        let groups = DriveGroups {
            counted: 0,
            not_counted: Some(10 * GB),
            ..DriveGroups::default()
        };
        let bar = done_bar(&groups, space(10 * GB, 90 * GB, 0));
        assert_eq!(colours(&bar), [Colour::NotCounted, Colour::Available]);
    }

    // ---- the bar while scanning ----

    #[test]
    fn while_scanning_the_bar_has_no_group_colours() {
        let bar = scanning_bar(96 * GB, space(341 * GB, 159 * GB, 24 * GB));
        assert_eq!(
            colours(&bar),
            [
                Colour::CountedSoFar,
                Colour::StillLooking,
                Colour::Kept,
                Colour::Available
            ]
        );
        let bytes: Vec<u64> = bar.parts.iter().map(|part| part.bytes).collect();
        assert_eq!(bytes, [96 * GB, 245 * GB, 24 * GB, 159 * GB]);
        assert_eq!(
            bar.words,
            "524 GB in all: Counted so far 96 GB, Still looking 245 GB, Kept for the system 24 GB, \
             Available 159 GB."
        );
    }

    #[test]
    fn counting_past_the_used_space_leaves_nothing_still_looking() {
        let bar = scanning_bar(400 * GB, space(341 * GB, 159 * GB, 0));
        assert_eq!(colours(&bar), [Colour::CountedSoFar, Colour::Available]);
        assert_eq!(bar.parts[0].bytes, 341 * GB);
    }

    #[test]
    fn at_the_start_nothing_is_counted_so_far() {
        let bar = scanning_bar(0, space(341 * GB, 159 * GB, 0));
        assert_eq!(colours(&bar), [Colour::StillLooking, Colour::Available]);
    }

    // ---- the rows ----

    #[test]
    fn the_rows_follow_the_board_and_name_the_groups() {
        let rows = group_rows(&board_groups(), Role::System);
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Your files",
                "Apps and system",
                "Caches, logs and Trash",
                "Not counted"
            ]
        );
        let sizes: Vec<&str> = rows.iter().map(|row| row.size.as_str()).collect();
        assert_eq!(sizes, ["182 GB", "74 GB", "21 GB", "42 GB"]);
        assert_eq!(
            colours_of(&rows),
            [
                Colour::Indigo,
                Colour::Teal,
                Colour::Plum,
                Colour::NotCounted
            ]
        );
        assert_eq!(
            rows[0].detail,
            "Everything in your home folder, with the files your apps keep there."
        );
        assert_eq!(
            rows[1].detail,
            "Arch Linux and the apps you installed. To remove an app, use Apps."
        );
        assert_eq!(
            rows[2].detail,
            "Leftovers that can usually go. Clean up shows what is safe to remove."
        );
        assert_eq!(
            rows[3].detail,
            "Folders only an administrator can read, and space the disk uses for itself."
        );
        assert_eq!(rows[0].button, None);
        assert_eq!(rows[1].button, None);
        assert_eq!(
            rows[2].button,
            Some((Press::OpenCleanUp, "Open Clean up".to_string()))
        );
        assert_eq!(rows[3].button, Some((Press::Why, "Why?".to_string())));
    }

    fn colours_of(rows: &[RowView]) -> Vec<Colour> {
        rows.iter().map(|row| row.colour).collect()
    }

    #[test]
    fn a_group_that_is_zero_has_no_row_and_not_counted_neither() {
        let mut groups = board_groups();
        groups
            .groups
            .retain(|g| g.kind != GroupKind::CachesLogsTrash);
        groups.not_counted = Some(0);
        let rows = group_rows(&groups, Role::System);
        assert_eq!(rows.len(), 2);
        groups.not_counted = None;
        assert_eq!(group_rows(&groups, Role::System).len(), 2);
    }

    #[test]
    fn a_cut_group_says_at_least_and_not_counted_has_no_figure() {
        let mut groups = board_groups();
        groups.partial = true;
        if let Some(apps) = groups
            .groups
            .iter_mut()
            .find(|g| g.kind == GroupKind::AppsAndSystem)
        {
            apps.at_least = true;
        }
        let rows = group_rows(&groups, Role::System);
        assert_eq!(rows[0].size, "182 GB");
        assert_eq!(rows[1].size, "at least 74 GB");
        assert_eq!(rows[3].title, "Not counted");
        assert_eq!(rows[3].size, "");
        assert_eq!(
            rows[3].detail,
            "Tidewise didn't look at everything, so it can't tell how much this is."
        );
        assert_eq!(rows[3].button, Some((Press::Why, "Why?".to_string())));
    }

    #[test]
    fn other_drives_have_their_own_words() {
        let groups = DriveGroups {
            groups: vec![group(GroupKind::FilesOnThisDrive, 604, false)],
            counted: 604 * GB,
            not_counted: Some(8 * GB),
            ..DriveGroups::default()
        };
        let rows = group_rows(&groups, Role::Other);
        assert_eq!(rows[0].title, "Files on this drive");
        assert_eq!(rows[0].detail, "Everything Tidewise counted on this drive.");
        assert_eq!(rows[0].colour, Colour::Indigo);
        assert_eq!(rows[1].detail, "Space the drive uses for itself.");

        let other = DriveGroups {
            groups: vec![group(GroupKind::OtherFiles, 5, false)],
            counted: 5 * GB,
            not_counted: Some(0),
            ..DriveGroups::default()
        };
        let rows = group_rows(&other, Role::Home);
        assert_eq!(rows[0].title, "Other files on this drive");
        assert_eq!(rows[0].detail, "Files outside your home folder.");
        assert_eq!(rows[0].colour, Colour::Teal);
        assert_eq!(rows.len(), 1);
    }

    // ---- Why? ----

    #[test]
    fn why_after_a_full_scan_explains_the_folders_and_offers_only_close() {
        let card = why_card(42 * GB, false, 577);
        assert_eq!(card.title, "42 GB isn't counted");
        assert_eq!(
            card.body,
            [
                "577 folders can only be read by an administrator, so Tidewise can't see how big they \
                 are. The rest is space the disk uses for itself.",
                "This is normal. Nothing was changed."
            ]
        );
        assert_eq!(card.primary, Some((Press::Close, "Close".to_string())));
        assert_eq!(card.secondary, None);
        let one = why_card(GB, false, 1);
        assert!(one.body[0].starts_with(
            "1 folder can only be read by an administrator, so Tidewise can't see how big it is."
        ));
        let none = why_card(GB, false, 0);
        assert_eq!(none.body[0], "This is space the disk uses for itself.");
    }

    #[test]
    fn why_after_a_cut_scan_uses_other_words() {
        let card = why_card(42 * GB, true, 577);
        assert_eq!(card.title, "Not counted");
        assert_eq!(
            card.body,
            [
                "Tidewise didn't look at everything, so it can't tell how much this is. Scan again \
                 for the full picture."
            ]
        );
        assert_eq!(card.primary, Some((Press::Close, "Close".to_string())));
    }

    // ---- notes ----

    #[test]
    fn the_btrfs_note_says_what_the_bar_does_when_more_was_counted() {
        let quiet = btrfs_note(None);
        assert_eq!(
            quiet,
            "On this drive, copies and snapshots can share space. Folders may add up to more than the \
             drive holds; the used and available figures above are right."
        );
        let over = btrfs_note(Some(12 * GB));
        assert!(over.starts_with(&quiet));
        assert!(over.contains("Together they add up to 12 GB more than the drive uses."));
        assert!(over.contains("in proportion"));
    }

    // ---- drives ----

    fn drive(name: &str, role: Role) -> Drive {
        Drive {
            key: DriveKey::Source("/dev/sda2".into()),
            role,
            name: name.to_string(),
            usb: false,
            btrfs: false,
            unverified: false,
            device: None,
            mounts: vec![details("/", "ext4", "/dev/sda2", 1)],
            space: Some(board_space()),
            answered: true,
        }
    }

    fn details(point: &str, fstype: &str, source: &str, id: u64) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: PathBuf::from(point),
                fstype: fstype.to_string(),
                source: source.into(),
            },
            id,
            parent_id: 0,
            device: (8, 2),
            root: PathBuf::from("/"),
        }
    }

    #[test]
    fn a_drive_says_its_name_its_space_and_whether_it_is_selected() {
        let system = drive("System disk", Role::System);
        assert_eq!(drive_detail(&system), "159 GB available");
        assert_eq!(
            drive_label(&system, true),
            "System disk, 159 GB available of 502 GB, selected"
        );
        assert_eq!(
            drive_label(&system, false),
            "System disk, 159 GB available of 502 GB, not selected"
        );
        let mut stuck = drive("Backup drive", Role::Other);
        stuck.answered = false;
        stuck.space = None;
        assert_eq!(drive_detail(&stuck), "Not answering");
        assert_eq!(
            drive_label(&stuck, false),
            "Backup drive, not answering, not selected"
        );
    }

    // ---- technical details ----

    fn scan_of(unreadable: u64, ended: Ended, io_errors: u64) -> Scan {
        Scan {
            mount_id: MountId::Unique(900),
            folders: Vec::new(),
            watched: Vec::new(),
            counted: Size {
                bytes: 291 * GB,
                items: 0,
            },
            looked: 1_204_310,
            ended,
            other_mounts: 0,
            skipped: 0,
            changed: 0,
            vanished_folders: 0,
            vanished_files: 0,
            io_errors,
            other_errors: 0,
            unreadable,
            unreadable_list: Vec::new(),
        }
    }

    fn report() -> DriveReport {
        let root = details("/", "ext4", "/dev/sda2", 1);
        let home = details("/home", "ext4", "/dev/sda3", 2);
        let snaps = details("/.snapshots", "btrfs", "/dev/sda2", 3);
        let lost = details("/mnt/usb", "vfat", "/dev/sdb1", 4);
        DriveReport {
            groups: board_groups(),
            mounts: vec![
                MountReport {
                    mount: root,
                    scan: Ok(scan_of(577, Ended::Whole, 0)),
                    gone: false,
                },
                MountReport {
                    mount: home,
                    scan: Ok(scan_of(0, Ended::Stopped, 0)),
                    gone: false,
                },
                MountReport {
                    mount: snaps,
                    scan: Err(Refused::Unreadable(io::ErrorKind::PermissionDenied)),
                    gone: false,
                },
                MountReport {
                    mount: lost,
                    scan: Err(Refused::Unreadable(io::ErrorKind::NotFound)),
                    gone: true,
                },
            ],
            same: vec![SameFiles {
                at: PathBuf::from("/mnt/btrfs/@home"),
                same_as: PathBuf::from("/home"),
            }],
            stopped: true,
        }
    }

    fn has(lines: &[String], text: &str) -> bool {
        lines.iter().any(|line| line == text)
    }

    #[test]
    fn the_technical_lines_name_every_mount_and_what_happened_to_it() {
        let mut left = Vec::new();
        left.push(LeftOut {
            point: PathBuf::from("/boot"),
            fstype: "vfat".to_string(),
            why: LeftOutWhy::BootFolder,
        });
        left.push(LeftOut {
            point: PathBuf::from("/mnt/odd"),
            fstype: "weirdfs".to_string(),
            why: LeftOutWhy::UnknownFileSystem,
        });
        let lines = technical_lines(&drive("System disk", Role::System), Some(&report()), &left);
        assert!(has(&lines, "/ \u{b7} ext4 \u{b7} /dev/sda2"), "{lines:#?}");
        assert!(has(&lines, "/home \u{b7} ext4 \u{b7} /dev/sda3"));
        assert!(has(
            &lines,
            "/ \u{b7} 1,204,310 items looked at, 577 folders could not be opened"
        ));
        assert!(has(&lines, "/home \u{b7} stopped before it was finished"));
        assert!(has(
            &lines,
            "/.snapshots \u{b7} not scanned: only an administrator can open it"
        ));
        assert!(has(&lines, "/mnt/usb \u{b7} disconnected during the scan"));
        assert!(has(&lines, "/mnt/btrfs/@home \u{b7} same files as /home"));
        assert!(has(&lines, "Kept for the system: 24,000,000,000 bytes"));
        assert!(has(
            &lines,
            "/boot (vfat) \u{b7} left out: it holds boot files"
        ));
        assert!(has(
            &lines,
            "/mnt/odd (weirdfs) \u{b7} left out: Tidewise doesn't know this file system"
        ));
        assert!(has(&lines, "Your files: 182,000,000,000 bytes"));
        assert!(has(&lines, "Caches, logs and Trash: 21,000,000,000 bytes"));
    }

    #[test]
    fn without_a_report_the_lines_list_the_mounts_and_say_when_a_drive_is_not_measured() {
        let mut ntfs = drive("Backup drive", Role::Other);
        ntfs.unverified = true;
        ntfs.mounts = vec![details("/run/media/me/disk", "fuseblk", "/dev/sdb1", 9)];
        let lines = technical_lines(&ntfs, None, &[]);
        assert!(has(
            &lines,
            "/run/media/me/disk \u{b7} fuseblk \u{b7} /dev/sdb1"
        ));
        assert!(has(
            &lines,
            "Not measured: folders on this kind of drive (NTFS through ntfs-3g) are not measured yet."
        ));
        let plain = technical_lines(&drive("System disk", Role::System), None, &[]);
        assert!(!plain.iter().any(|line| line.starts_with("Not measured")));
        assert!(
            plain
                .iter()
                .all(|line| !line.contains("bytes") || line.starts_with("Kept"))
        );
    }

    #[allow(dead_code)]
    fn path(text: &str) -> &Path {
        Path::new(text)
    }
}
