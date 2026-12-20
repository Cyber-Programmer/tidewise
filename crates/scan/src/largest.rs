//! The largest files of a scan (WBS 9.5, decision 0023): the 50 biggest regular files for each of 6 type groups and
//! 3 age groups, so every filter of the screen ("Videos", "Over 6 months ago") is exact. "Now" is an argument: this
//! crate reads no clock. No panics: no indexing, no `unwrap` outside the tests.

use std::os::fd::BorrowedFd;

use crate::FileKind;

/// How many files each list keeps.
pub const MOST_PER_LIST: usize = 50;

const SECONDS_PER_DAY: i64 = 86_400;
/// Under this many whole days since the last change a file is "under 6 months".
const SIX_MONTHS_DAYS: i64 = 183;
/// From this many whole days a file is "over 1 year".
const ONE_YEAR_DAYS: i64 = 365;

/// The six type groups of the screen. Archives and disk images are one group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Videos,
    Pictures,
    Music,
    Archives,
    Documents,
    Other,
}

impl Group {
    pub const ALL: [Group; 6] = [
        Group::Videos,
        Group::Pictures,
        Group::Music,
        Group::Archives,
        Group::Documents,
        Group::Other,
    ];

    pub fn of(kind: FileKind) -> Self {
        match kind {
            FileKind::Video => Group::Videos,
            FileKind::Picture => Group::Pictures,
            FileKind::Audio => Group::Music,
            FileKind::Archive | FileKind::DiskImage => Group::Archives,
            FileKind::Document => Group::Documents,
            FileKind::Other => Group::Other,
        }
    }

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|group| *group == self)
            .unwrap_or(0)
    }
}

/// How long ago a file was last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Age {
    /// Under 6 months, and any date in the future.
    Recent,
    /// 6 to 12 months.
    Middle,
    /// Over 1 year.
    Old,
}

impl Age {
    pub const ALL: [Age; 3] = [Age::Recent, Age::Middle, Age::Old];

    /// Whole days from `changed` to `now`, both in seconds since 1970. A date in the future is 0 days: it counts as
    /// recent, a clock that is off must not make a file look ancient.
    pub fn of(changed: i64, now: i64) -> Self {
        let days = now.saturating_sub(changed).max(0) / SECONDS_PER_DAY;
        if days < SIX_MONTHS_DAYS {
            Age::Recent
        } else if days < ONE_YEAR_DAYS {
            Age::Middle
        } else {
            Age::Old
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|age| *age == self).unwrap_or(0)
    }
}

/// One of the largest files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BigFile {
    /// From the start of the scan, the names joined by `/`, as bytes.
    pub path: Vec<u8>,
    /// Space on disk (`blocks × 512`).
    pub bytes: u64,
    /// Last change, seconds since 1970.
    pub changed: i64,
    /// The file has more than one name; it is listed once, at the first name the scan reached.
    pub other_names: bool,
    pub group: Group,
    pub age: Age,
}

/// What the scan gives back for Largest files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Largest {
    /// Up to [`MOST_PER_LIST`] files per (group, age), in no set order.
    pub files: Vec<BigFile>,
    /// How many paths were built: only files that entered a list get one (the tests check this).
    pub paths_built: u64,
}

/// What to keep, asked by the caller.
pub struct LargestAsk<'a> {
    /// Now, seconds since 1970.
    pub now: i64,
    /// `Some(i)`: only files below `Ask::watch[i]` (the home folder) are listed; the start itself may be that
    /// folder. `None`: every file.
    pub within: Option<usize>,
    /// Folders whose files are not listed (a Trash). Their files still count in every size.
    pub leave_out: Vec<BorrowedFd<'a>>,
}
