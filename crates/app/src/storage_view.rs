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

use std::io;

use tidewise_core::disk_scan::{Ended, Refused};
use tidewise_core::drive_groups::{DriveGroups, Group, GroupKind};
use tidewise_core::drive_scan::{DriveReport, MountReport};
use tidewise_core::drives::{Drive, LeftOut, LeftOutWhy, Role, Space};
use tidewise_core::mountinfo::MountDetails;

use crate::clean_view::count;
use crate::storage_size::storage_size;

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
    /// Browse the person's home folder.
    BrowseHome,
    /// Browse from `/`.
    BrowseRoot,
    /// Browse from the top of the selected drive.
    BrowseTop,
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

/// A drive button at the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveButton {
    pub name: String,
    /// "159 GB available", "Not answering".
    pub detail: String,
    pub selected: bool,
    pub usb: bool,
    /// What a screen reader says.
    pub label: String,
}

/// The white panel: the big number, the button, the notes and the bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Panel {
    /// "159 GB".
    pub available: String,
    /// "available of 502 GB".
    pub of_total: String,
    /// Scan again, or Stop; `false`: it is there but cannot be pressed (the scan is being stopped).
    pub button: Option<(Press, String, bool)>,
    /// Above the bar: "You stopped the scan...", or why the drive is not measured.
    pub notice: String,
    pub bar: Bar,
    /// "1,204,310 items looked at \u{b7} 18 s", while a scan runs.
    pub progress: String,
    /// Under the progress line.
    pub scan_notes: Vec<String>,
    /// The btrfs note.
    pub note: String,
}

/// Everything the screen shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StorageView {
    /// The first list of drives has not come yet.
    pub loading: bool,
    pub drives: Vec<DriveButton>,
    pub panel: Option<Panel>,
    pub rows: Vec<RowView>,
    /// Notices: in place of the panel, or (a read error) above it.
    pub cards: Vec<Card>,
    /// The Why? card, or "Don't see a drive?": in place of the rows.
    pub overlay: Option<Card>,
    /// "Browse everything from /", on a finished system disk.
    pub browse_all: Option<(Press, String)>,
    /// The browsing screen, which takes the place of everything above while a folder is open.
    pub browse: Option<crate::storage_browse::BrowseView>,
    /// The tabs "What uses space" and "Largest files" show (a drive is chosen, no folder is open).
    pub tabs: bool,
    /// 0: What uses space, 1: Largest files.
    pub tab: usize,
    /// The Largest files tab, instead of the panel and the rows.
    pub largest: Option<crate::storage_largest::LargestView>,
    /// "Show technical details" or "Hide technical details".
    pub technical_link: String,
    /// Empty while the details are hidden.
    pub technical: Vec<String>,
    /// Move to Trash: the button or its reason, the steps in the bar, the card of the overlay.
    pub trash: crate::storage_trash::TrashView,
}

/// The pixel width of each part of a bar `width` wide. A part with no bytes gets 0 and no gap. The others share
/// `width` minus the gaps in proportion to their bytes, none under [`MIN_PART`]; what flooring and the minimums
/// change is taken from, or given to, the largest part, so that parts and gaps always fill the bar exactly.
pub fn bar_widths(bytes: &[u64], width: u32) -> Vec<u32> {
    let mut widths = vec![0_u32; bytes.len()];
    let present: Vec<usize> = (0..bytes.len())
        .filter(|&i| bytes.get(i).is_some_and(|b| *b > 0))
        .collect();
    let Some(&first) = present.first() else {
        return widths;
    };
    let size = |i: usize| u128::from(bytes.get(i).copied().unwrap_or(0));
    let gaps = GAP.saturating_mul(u32::try_from(present.len() - 1).unwrap_or(u32::MAX));
    let room = width.saturating_sub(gaps);
    let total: u128 = present.iter().map(|&i| size(i)).sum();
    // Each part's share, floored, with what the flooring dropped.
    let mut remainders: Vec<(u128, usize)> = Vec::new();
    for &i in &present {
        let exact = u128::from(room) * size(i);
        let floor = u32::try_from(exact / total).unwrap_or(u32::MAX);
        if let Some(slot) = widths.get_mut(i) {
            *slot = floor;
        }
        // A part that will be lifted to the minimum anyway takes no share of the leftover.
        if floor >= MIN_PART {
            remainders.push((exact % total, i));
        }
    }
    // The pixels the flooring dropped go to the parts that lost the most of a pixel (the bigger one on a tie).
    let mut leftover = room.saturating_sub(widths.iter().sum::<u32>());
    remainders.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(size(b.1).cmp(&size(a.1)))
            .then(a.1.cmp(&b.1))
    });
    for (_, i) in remainders {
        if leftover == 0 {
            break;
        }
        if let Some(slot) = widths.get_mut(i) {
            *slot += 1;
            leftover -= 1;
        }
    }
    // A part that is not zero is always drawn.
    for &i in &present {
        if let Some(slot) = widths.get_mut(i) {
            *slot = (*slot).max(MIN_PART);
        }
    }
    // What the minimums added comes off the largest parts; what is still missing goes to the largest.
    let mut by_size = present.clone();
    by_size.sort_by(|a, b| size(*b).cmp(&size(*a)).then(a.cmp(b)));
    let mut sum = widths.iter().sum::<u32>();
    for &i in &by_size {
        if sum <= room {
            break;
        }
        if let Some(slot) = widths.get_mut(i) {
            let take = (*slot - MIN_PART).min(sum - room);
            *slot -= take;
            sum -= take;
        }
    }
    if sum < room
        && let Some(slot) = by_size
            .first()
            .or(Some(&first))
            .and_then(|&i| widths.get_mut(i))
    {
        *slot += room - sum;
    }
    widths
}

/// What the "at least" and the figures of a group say.
fn figure(bytes: u64, at_least: bool) -> String {
    if at_least {
        format!("at least {}", storage_size(bytes))
    } else {
        storage_size(bytes)
    }
}

/// The group's place on the screen, its colour and its words. The order is the board's: your files, apps and
/// system, then caches.
fn group_look(kind: GroupKind) -> (u8, Colour, &'static str) {
    match kind {
        GroupKind::YourFiles => (
            0,
            Colour::Indigo,
            "Everything in your home folder, with the files your apps keep there.",
        ),
        GroupKind::FilesOnThisDrive => (
            0,
            Colour::Indigo,
            "Everything Tidewise counted on this drive.",
        ),
        GroupKind::AppsAndSystem => (
            1,
            Colour::Teal,
            "Arch Linux and the apps you installed. To remove an app, use Apps.",
        ),
        GroupKind::OtherFiles => (1, Colour::Teal, "Files outside your home folder."),
        GroupKind::CachesLogsTrash => (
            2,
            Colour::Plum,
            "Leftovers that can usually go. Clean up shows what is safe to remove.",
        ),
    }
}

/// The groups that are not zero, in screen order.
fn shown_groups(groups: &DriveGroups) -> Vec<(Group, Colour, &'static str)> {
    let mut shown: Vec<(u8, Group, Colour, &'static str)> = groups
        .groups
        .iter()
        .filter(|group| group.bytes > 0)
        .map(|group| {
            let (place, colour, detail) = group_look(group.kind);
            (place, *group, colour, detail)
        })
        .collect();
    shown.sort_by_key(|(place, ..)| *place);
    shown
        .into_iter()
        .map(|(_, group, colour, detail)| (group, colour, detail))
        .collect()
}

fn legend_item(colour: Colour, name: &str, size: String) -> LegendItem {
    LegendItem {
        colour,
        name: name.to_string(),
        size,
    }
}

/// Parts and legend into a bar, with its sentence.
fn bar_of(parts: Vec<BarPart>, legend: Vec<LegendItem>, space: Space) -> Bar {
    let total = space
        .used
        .saturating_add(space.reserved)
        .saturating_add(space.available);
    let items: Vec<String> = legend
        .iter()
        .map(|item| {
            if item.size.is_empty() {
                item.name.clone()
            } else {
                format!("{} {}", item.name, item.size)
            }
        })
        .collect();
    Bar {
        parts,
        legend,
        words: format!("{} in all: {}.", storage_size(total), items.join(", ")),
    }
}

/// The two parts every bar ends with: Kept for the system, then Available.
fn tail(parts: &mut Vec<BarPart>, legend: &mut Vec<LegendItem>, space: Space) {
    for (colour, name, bytes) in [
        (Colour::Kept, "Kept for the system", space.reserved),
        (Colour::Available, "Available", space.available),
    ] {
        if bytes > 0 {
            parts.push(BarPart { colour, bytes });
            legend.push(legend_item(colour, name, storage_size(bytes)));
        }
    }
}

/// The bar of a finished (or stopped) scan.
pub fn done_bar(groups: &DriveGroups, space: Space) -> Bar {
    let shown = shown_groups(groups);
    // More counted than used (btrfs): the groups are drawn in proportion to the used space.
    let mut drawn: Vec<u64> = shown.iter().map(|(group, ..)| group.bytes).collect();
    if groups.counted_over_used.is_some() && groups.counted > 0 {
        let scaled: Vec<u64> = drawn
            .iter()
            .map(|bytes| {
                let part = u128::from(*bytes) * u128::from(space.used) / u128::from(groups.counted);
                u64::try_from(part).unwrap_or(u64::MAX)
            })
            .collect();
        let left = space.used.saturating_sub(scaled.iter().sum());
        drawn = scaled;
        if let Some(largest) = (0..drawn.len()).max_by_key(|&i| drawn.get(i).copied().unwrap_or(0))
            && let Some(slot) = drawn.get_mut(largest)
        {
            *slot += left;
        }
    }
    let (mut parts, mut legend) = (Vec::new(), Vec::new());
    for ((group, colour, _), bytes) in shown.iter().zip(drawn) {
        parts.push(BarPart {
            colour: *colour,
            bytes,
        });
        legend.push(legend_item(
            *colour,
            group.kind.label(),
            figure(group.bytes, group.at_least),
        ));
    }
    if let Some(bytes) = groups.not_counted.filter(|bytes| *bytes > 0) {
        parts.push(BarPart {
            colour: Colour::NotCounted,
            bytes,
        });
        let size = if groups.partial {
            String::new()
        } else {
            storage_size(bytes)
        };
        legend.push(legend_item(Colour::NotCounted, "Not counted", size));
    }
    tail(&mut parts, &mut legend, space);
    bar_of(parts, legend, space)
}

/// The bar of a drive that was not measured: used, kept for the system and available, from the drive's own figures.
pub fn used_bar(space: Space) -> Bar {
    let mut parts = Vec::new();
    let mut legend = Vec::new();
    if space.used > 0 {
        parts.push(BarPart {
            colour: Colour::Indigo,
            bytes: space.used,
        });
        legend.push(legend_item(
            Colour::Indigo,
            "Used",
            storage_size(space.used),
        ));
    }
    tail(&mut parts, &mut legend, space);
    bar_of(parts, legend, space)
}

/// The bar while a scan runs: no group colours, no percentage.
pub fn scanning_bar(counted: u64, space: Space) -> Bar {
    let counted = counted.min(space.used);
    let (mut parts, mut legend) = (Vec::new(), Vec::new());
    for (colour, name, bytes) in [
        (Colour::CountedSoFar, "Counted so far", counted),
        (Colour::StillLooking, "Still looking", space.used - counted),
    ] {
        if bytes > 0 {
            parts.push(BarPart { colour, bytes });
            legend.push(legend_item(colour, name, storage_size(bytes)));
        }
    }
    tail(&mut parts, &mut legend, space);
    bar_of(parts, legend, space)
}

const NOT_COUNTED_SYSTEM: &str =
    "Folders only an administrator can read, and space the disk uses for itself.";
const NOT_COUNTED_OTHER: &str = "Space the drive uses for itself.";
const NOT_COUNTED_CUT: &str =
    "Tidewise didn't look at everything, so it can't tell how much this is.";

/// The rows under the bar: one per group, then Not counted.
pub fn group_rows(groups: &DriveGroups, role: Role) -> Vec<RowView> {
    let mut rows: Vec<RowView> = shown_groups(groups)
        .into_iter()
        .map(|(group, colour, detail)| RowView {
            colour,
            size: figure(group.bytes, group.at_least),
            title: group.kind.label().to_string(),
            detail: detail.to_string(),
            button: match group.kind {
                GroupKind::CachesLogsTrash => {
                    Some((Press::OpenCleanUp, "Open Clean up".to_string()))
                }
                GroupKind::YourFiles => Some((Press::BrowseHome, "Browse".to_string())),
                GroupKind::AppsAndSystem => Some((Press::BrowseRoot, "Browse".to_string())),
                GroupKind::OtherFiles | GroupKind::FilesOnThisDrive => {
                    Some((Press::BrowseTop, "Browse".to_string()))
                }
            },
        })
        .collect();
    if let Some(bytes) = groups.not_counted.filter(|bytes| *bytes > 0) {
        let (size, detail) = if groups.partial {
            (String::new(), NOT_COUNTED_CUT)
        } else if role == Role::System {
            (storage_size(bytes), NOT_COUNTED_SYSTEM)
        } else {
            (storage_size(bytes), NOT_COUNTED_OTHER)
        };
        rows.push(RowView {
            colour: Colour::NotCounted,
            size,
            title: "Not counted".to_string(),
            detail: detail.to_string(),
            button: Some((Press::Why, "Why?".to_string())),
        });
    }
    rows
}

fn close_button() -> Option<(Press, String)> {
    Some((Press::Close, "Close".to_string()))
}

/// The "Why?" card of Not counted. `unreadable` is how many folders only an administrator can read.
pub fn why_card(not_counted: u64, partial: bool, unreadable: u64) -> Card {
    if partial {
        return Card {
            title: "Not counted".to_string(),
            body: vec![
                "Tidewise didn't look at everything, so it can't tell how much this is. Scan again for \
                 the full picture."
                    .to_string(),
            ],
            primary: close_button(),
            ..Card::default()
        };
    }
    let first = match unreadable {
        0 => "This is space the disk uses for itself.".to_string(),
        1 => "1 folder can only be read by an administrator, so Tidewise can't see how big it is. \
              The rest is space the disk uses for itself."
            .to_string(),
        many => format!(
            "{} folders can only be read by an administrator, so Tidewise can't see how big they \
             are. The rest is space the disk uses for itself.",
            count(many)
        ),
    };
    Card {
        title: format!("{} isn't counted", storage_size(not_counted)),
        body: vec![first, "This is normal. Nothing was changed.".to_string()],
        primary: close_button(),
        ..Card::default()
    }
}

/// The note under the bar of a btrfs drive.
pub fn btrfs_note(over: Option<u64>) -> String {
    let mut note =
        "On this drive, copies and snapshots can share space. Folders may add up to more than \
                    the drive holds; the used and available figures above are right."
            .to_string();
    if let Some(over) = over {
        note.push_str(&format!(
            " Together they add up to {} more than the drive uses. The bar shows them in proportion \
             to the space that is used.",
            storage_size(over)
        ));
    }
    note
}

fn total_of(space: Space) -> u64 {
    space
        .used
        .saturating_add(space.reserved)
        .saturating_add(space.available)
}

/// What a drive button says, for a screen reader.
pub fn drive_label(drive: &Drive, selected: bool) -> String {
    let space = match (drive.answered, drive.space) {
        (false, _) => "not answering".to_string(),
        (true, None) => "size unknown".to_string(),
        (true, Some(space)) => format!(
            "{} available of {}",
            storage_size(space.available),
            storage_size(total_of(space))
        ),
    };
    let choice = if selected { "selected" } else { "not selected" };
    format!("{}, {space}, {choice}", drive.name)
}

/// What a drive button shows under its name.
pub fn drive_detail(drive: &Drive) -> String {
    match (drive.answered, drive.space) {
        (false, _) => "Not answering".to_string(),
        (true, None) => "Size unknown".to_string(),
        (true, Some(space)) => format!("{} available", storage_size(space.available)),
    }
}

fn bytes_text(bytes: u64) -> String {
    format!("{} bytes", count(bytes))
}

/// The technical details: mounts, "same files as", refusals, reserved space, drives left out, exact bytes.
pub fn technical_lines(
    drive: &Drive,
    report: Option<&DriveReport>,
    left_out: &[LeftOut],
) -> Vec<String> {
    let mut lines = Vec::new();
    let mount_line = |mount: &MountDetails| {
        format!(
            "{} \u{b7} {} \u{b7} {}",
            mount.mount.point.display(),
            mount.mount.fstype,
            mount.mount.source.to_string_lossy()
        )
    };
    match report {
        Some(report) => {
            for found in &report.mounts {
                lines.extend(mount_lines(found, &mount_line));
            }
            for same in &report.same {
                lines.push(format!(
                    "{} \u{b7} same files as {}",
                    same.at.display(),
                    same.same_as.display()
                ));
            }
        }
        None => lines.extend(drive.mounts.iter().map(mount_line)),
    }
    if let Some(space) = drive.space.filter(|space| space.reserved > 0) {
        lines.push(format!(
            "Kept for the system: {}",
            bytes_text(space.reserved)
        ));
    }
    lines.extend(left_out_lines(left_out));
    if drive.unverified {
        lines.push(
            "Not measured: folders on this kind of drive (NTFS through ntfs-3g) are not measured yet."
                .to_string(),
        );
    }
    if let Some(report) = report {
        for (group, ..) in shown_groups(&report.groups) {
            lines.push(format!(
                "{}: {}",
                group.kind.label(),
                bytes_text(group.bytes)
            ));
        }
        if let (Some(bytes), false) = (report.groups.not_counted, report.groups.partial) {
            lines.push(format!("Not counted: {}", bytes_text(bytes)));
        }
    }
    lines
}

/// The drives that were left out, and why.
pub fn left_out_lines(left_out: &[LeftOut]) -> Vec<String> {
    left_out
        .iter()
        .map(|left| {
            let why = match left.why {
                LeftOutWhy::BootFolder => "it holds boot files",
                LeftOutWhy::UnknownFileSystem => "Tidewise doesn't know this file system",
            };
            format!(
                "{} ({}) \u{b7} left out: {why}",
                left.point.display(),
                left.fstype
            )
        })
        .collect()
}

/// What happened to one scanned mount.
fn mount_lines(found: &MountReport, mount_line: &dyn Fn(&MountDetails) -> String) -> Vec<String> {
    let point = found.mount.mount.point.display();
    let mut lines = vec![mount_line(&found.mount)];
    match &found.scan {
        Ok(scan) => {
            let mut line = format!("{point} \u{b7} {} items looked at", count(scan.looked));
            if scan.unreadable > 0 {
                line.push_str(&format!(
                    ", {} folders could not be opened",
                    count(scan.unreadable)
                ));
            }
            lines.push(line);
            match scan.ended {
                Ended::Whole => {}
                Ended::Stopped => {
                    lines.push(format!("{point} \u{b7} stopped before it was finished"));
                }
                Ended::Limit(_) => lines.push(format!("{point} \u{b7} cut by a limit")),
            }
            let errors = scan.io_errors.saturating_add(scan.other_errors);
            if errors > 0 {
                lines.push(format!(
                    "{point} \u{b7} the drive reported {} read errors",
                    count(errors)
                ));
            }
        }
        Err(_) if found.gone => lines.push(format!("{point} \u{b7} disconnected during the scan")),
        Err(Refused::Unreadable(io::ErrorKind::PermissionDenied)) => lines.push(format!(
            "{point} \u{b7} not scanned: only an administrator can open it"
        )),
        Err(_) => lines.push(format!(
            "{point} \u{b7} not scanned: it could not be opened"
        )),
    }
    lines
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
        assert_eq!(
            rows[0].button,
            Some((Press::BrowseHome, "Browse".to_string()))
        );
        assert_eq!(
            rows[1].button,
            Some((Press::BrowseRoot, "Browse".to_string()))
        );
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
    fn the_files_of_a_drive_and_other_files_browse_from_the_top_of_the_drive() {
        let groups = DriveGroups {
            groups: vec![
                Group {
                    kind: GroupKind::FilesOnThisDrive,
                    bytes: 5 * GB,
                    at_least: false,
                },
                Group {
                    kind: GroupKind::OtherFiles,
                    bytes: 2 * GB,
                    at_least: false,
                },
            ],
            counted: 7 * GB,
            not_counted: None,
            counted_over_used: None,
            partial: false,
        };
        let rows = group_rows(&groups, Role::Other);
        for row in &rows {
            assert_eq!(row.button, Some((Press::BrowseTop, "Browse".to_string())));
        }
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
            largest: Default::default(),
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
            skips: Vec::new(),
            stopped: true,
            largest: Default::default(),
        }
    }

    fn has(lines: &[String], text: &str) -> bool {
        lines.iter().any(|line| line == text)
    }

    #[test]
    fn the_technical_lines_name_every_mount_and_what_happened_to_it() {
        let left = vec![
            LeftOut {
                point: PathBuf::from("/boot"),
                fstype: "vfat".to_string(),
                why: LeftOutWhy::BootFolder,
            },
            LeftOut {
                point: PathBuf::from("/mnt/odd"),
                fstype: "weirdfs".to_string(),
                why: LeftOutWhy::UnknownFileSystem,
            },
        ];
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

    #[test]
    fn the_bar_of_a_drive_not_measured_names_its_used_part_used() {
        let space = Space {
            used: 319 * GB,
            available: 159 * GB,
            reserved: 24 * GB,
        };
        let bar = used_bar(space);
        let names: Vec<&str> = bar.legend.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["Used", "Kept for the system", "Available"]);
        assert_eq!(bar.legend[0].size, "319 GB");
        assert_eq!(bar.parts[0].colour, Colour::Indigo);
        assert_eq!(
            bar.words,
            "502 GB in all: Used 319 GB, Kept for the system 24 GB, Available 159 GB."
        );
    }
}
