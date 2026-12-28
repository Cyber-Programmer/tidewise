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
//! - **A scan that stops moving** (no heartbeat for [`STALL_AFTER`]) says so, and can be left: the drive is "not
//!   scanned" again and its result is thrown away. While its thread lives, that mounting is not scanned again (each
//!   try would leave one more stuck thread). A drive that goes away mid-scan is left the same way.
//! - **A selected drive that goes away** stays on screen as a "disconnected" card until a button is pressed.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tidewise_core::disk_scan::{Progress, Refused};
use tidewise_core::drive_scan::{DriveReport, DriveResult};
use tidewise_core::drives::{Drive, DriveKey, LeftOut, Role, Space};
use tidewise_core::folder_known::{known_children, mount_size};
use tidewise_core::folder_read::ReadEvent;
use tidewise_core::mountinfo::{MountDetails, parse_mount_details};
use tidewise_core::trash_start::Surroundings;

use crate::clean_view::count;
use crate::storage_browse::{BrowseKey, BrowsePress, Browsing, Outcome, ReadAsk, Step};
use crate::storage_largest::{Largest, Source};
use crate::storage_size::storage_size;
use crate::storage_trash::{Item, TrashFlow, TrashView};
use crate::storage_view::{
    Card, DriveButton, Panel, Press, StorageView, btrfs_note, done_bar, drive_detail, drive_label,
    group_rows, left_out_lines, scanning_bar, technical_lines, why_card,
};

/// A scan with no heartbeat for this long is "not answering".
pub const STALL_AFTER: Duration = Duration::from_secs(15);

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
pub fn mounting_of(drive: &Drive, main: &MountDetails, unique: Option<u64>) -> Mounting {
    let token = match unique {
        Some(id) => MountToken::Unique(id),
        None => MountToken::Plain {
            id: main.id,
            name: drive.name.clone(),
            total: drive.space.map_or(0, total_of),
        },
    };
    Mounting {
        key: drive.key.clone(),
        token,
        fstype: main.mount.fstype.clone(),
    }
}

fn total_of(space: Space) -> u64 {
    space
        .used
        .saturating_add(space.reserved)
        .saturating_add(space.available)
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
    /// The person's home folder, links followed (where Your files is browsed from).
    pub home: Option<PathBuf>,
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
    /// Stop waiting for this scan: ask it to stop, keep its thread apart, throw its result away, and say
    /// [`StorageModel::waiting_ended`] when the thread has ended.
    Abandon {
        number: u64,
    },
    OpenCleanUp,
    /// Read a folder for the browsing screen.
    Read {
        number: u64,
        ask: Box<ReadAsk>,
    },
    StopRead {
        number: u64,
    },
    /// Check an item for Move to Trash. The glue builds the request on the check's own thread.
    TrashCheck {
        number: u64,
        item: Box<Item>,
    },
    /// Move what check `check` passed, as task `number`.
    TrashMove {
        number: u64,
        check: u64,
    },
    /// Ask a check or a move to stop.
    TrashStop {
        number: u64,
    },
    /// Let go of what check `check` passed.
    TrashDrop {
        check: u64,
    },
    /// Read `user-dirs.dirs` once, on a worker: the answer goes to `main_folders_read`.
    TrashMainFolders {
        number: u64,
        user_dirs: PathBuf,
    },
    /// An item went to the Trash: what Clean up read is old.
    TrashMoved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    NotScanned,
    Scanning {
        number: u64,
        progress: Progress,
        seconds: u64,
        stopping: bool,
        /// The last heartbeat count, and when (since the scan began) it last changed.
        beats: u64,
        beat_at: Duration,
        stalled: bool,
    },
    Done(Box<DriveReport>),
    /// The scan found the drive gone.
    Gone,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The drive as the result was made with it: the figures of the bar belong to it.
    listed: ListedDrive,
    /// The drive as the latest list has it. A new scan starts from this one.
    fresh: ListedDrive,
    state: State,
    /// The time of day the scan ended ("15:40"), when the glue said it; empty otherwise.
    done_at: String,
}

/// The selected drive after it went away: it stays on screen until a button is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ghost {
    listed: ListedDrive,
    /// A scan was running (or had found it gone) when it went.
    during_scan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Selected {
    Nothing,
    Drive(Mounting),
    Ghost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Why,
    Help,
}

/// The list that is being read.
#[derive(Debug, Clone, Copy)]
struct InFlight {
    number: u64,
    /// Asked for by Scan again: it looks at drives that did not answer too.
    retry: bool,
}

#[derive(Debug, Default)]
pub struct StorageModel {
    entries: Vec<Entry>,
    left_out: Vec<LeftOut>,
    ghost: Option<Ghost>,
    selected: Option<Selected>,
    overlay: Option<Overlay>,
    technical: bool,
    numbers: u64,
    listing: Option<InFlight>,
    /// The mounts changed while a list was being read: one more list after it.
    relist: bool,
    /// Scan again was pressed while a list without a retry was being read.
    want_retry: bool,
    /// Scan again was pressed: the selected drive is scanned anew when the retry list arrives.
    rescan: bool,
    /// The latest mountinfo text.
    seen: Option<Vec<u8>>,
    /// The first list has been read.
    started: bool,
    /// The folder being browsed, with the way back to it.
    browse: Option<Browsing>,
    /// The person's home folder, as the latest list gave it.
    home: Option<PathBuf>,
    /// Abandoned scans whose thread has not ended, by number, with the mounting each was on.
    waiting: HashMap<u64, Mounting>,
    /// Folder reads that were started and have not ended, by number. It outlives the browsing screen: a folder with a
    /// read in here is not read again, so a stuck folder costs one thread however often it is opened.
    unended: HashMap<u64, (Mounting, PathBuf)>,
    /// 0: What uses space, 1: Largest files.
    tab: usize,
    /// The Largest files tab: its filters and its selection.
    largest: Largest,
    /// Move to Trash: the steps, the main folders (read once on a worker), the session and the mount table.
    trash: TrashFlow,
    trash_folders: trash::MainFolders,
    session: Surroundings,
    table: Vec<MountDetails>,
}

/// The Largest files of the selected drive, with who they belong to (the drive and the scan's time): the lists of a
/// finished scan, or why there is none (a scan runs, the drive is not scanned, an old scan is still waited for).
fn largest_of<'a>(
    entries: &'a [Entry],
    selected: Option<&Selected>,
    waiting: &HashMap<u64, Mounting>,
) -> Option<(String, Source<'a>)> {
    let Some(Selected::Drive(mounting)) = selected else {
        return None;
    };
    let entry = entries
        .iter()
        .find(|entry| entry.listed.mounting == *mounting)?;
    let source = match &entry.state {
        State::Done(report) => Source::Ready(&report.largest),
        // Not scanned, or the scan failed: the other tab offers a scan, and so does this one, unless the thread of an
        // old scan is still being waited for (then nothing can be started).
        State::NotScanned | State::Failed if waiting.values().any(|held| held == mounting) => {
            Source::StillWaiting
        }
        State::NotScanned | State::Failed => Source::NotScanned,
        State::Scanning { .. } | State::Gone => Source::Waiting,
    };
    Some((format!("{mounting:?}@{}", entry.done_at), source))
}

fn can_scan(drive: &Drive) -> bool {
    drive.answered && !drive.unverified
}

impl StorageModel {
    pub fn new() -> Self {
        Self::default()
    }

    fn selection(&self) -> &Selected {
        self.selected.as_ref().unwrap_or(&Selected::Nothing)
    }

    fn next_number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    fn issue_list(&mut self, retry: bool) -> Work {
        let number = self.next_number();
        self.listing = Some(InFlight { number, retry });
        let skip = if retry {
            Vec::new()
        } else {
            self.entries
                .iter()
                .filter(|entry| !entry.listed.drive.answered)
                .map(|entry| entry.listed.drive.key.clone())
                .collect()
        };
        Work::List { number, skip }
    }

    /// The screen was shown.
    pub fn opened(&mut self) -> Vec<Work> {
        let mut work = Vec::new();
        // Coming back to Storage: the open folder is read again, and the selection and the scroll are put back.
        if self.browse.is_some() {
            let number = self.next_number();
            let steps = self
                .browse
                .as_mut()
                .map(|browse| browse.reload(number))
                .unwrap_or_default();
            work.extend(self.work_of(steps));
        }
        if self.listing.is_none() {
            work.push(self.issue_list(false));
        }
        work
    }

    /// The glue looked at `/proc/self/mountinfo`: the list is read again only when the text changed.
    pub fn mounts_changed(&mut self, text: &[u8]) -> Vec<Work> {
        if self.seen.as_deref() == Some(text) {
            return Vec::new();
        }
        self.seen = Some(text.to_vec());
        self.table = parse_mount_details(text);
        if self.listing.is_some() {
            self.relist = true;
            return Vec::new();
        }
        vec![self.issue_list(false)]
    }

    /// The list asked for by `Work::List` number `number`, made from `text` (the mountinfo it read).
    pub fn listed(&mut self, number: u64, listed: Listed, text: Vec<u8>) -> Vec<Work> {
        let Some(flight) = self.listing.filter(|flight| flight.number == number) else {
            return Vec::new();
        };
        self.listing = None;
        if !self.relist {
            self.table = parse_mount_details(&text);
            self.seen = Some(text);
        }
        let mut work = Vec::new();
        let first = !self.started;
        self.started = true;
        let consume = flight.retry && self.rescan;
        if flight.retry {
            self.rescan = false;
            self.want_retry = false;
        }
        self.left_out = listed.left_out;
        self.home = listed.home;
        self.merge(listed.drives, &mut work);
        self.settle_selection(first, consume, &mut work);
        work.extend(self.trash_wants_main_folders());
        if self.relist || self.want_retry {
            let retry = self.want_retry;
            self.relist = false;
            self.want_retry = false;
            if retry {
                // Scan again is still wanted: the retry list will scan.
                self.rescan = true;
            }
            work.push(self.issue_list(retry));
        }
        work
    }

    /// Matches the new list with what is known: a result is kept only for the same mounting.
    fn merge(&mut self, listed: Vec<ListedDrive>, work: &mut Vec<Work>) {
        let mut old = std::mem::take(&mut self.entries);
        for new in listed {
            let found = old
                .iter()
                .position(|entry| entry.listed.mounting == new.mounting);
            let entry = match found {
                Some(at) => {
                    let mut entry = old.remove(at);
                    // A result keeps the figures it was made with, and so does a drive that is being waited for (a
                    // list may get no answer from it); the rest follows the list.
                    if matches!(entry.state, State::NotScanned | State::Failed | State::Gone)
                        && !self.is_waiting(&new.mounting)
                    {
                        entry.listed = new.clone();
                    }
                    entry.fresh = new;
                    entry
                }
                None => Entry {
                    listed: new.clone(),
                    fresh: new,
                    state: State::NotScanned,
                    done_at: String::new(),
                },
            };
            self.entries.push(entry);
        }
        // What is left has gone, or is another mounting of the same key.
        for gone in old {
            let mut during_scan = matches!(gone.state, State::Scanning { .. } | State::Gone);
            // Whether it is stuck or not, nobody waits for a scan of a drive that has gone.
            if let State::Scanning { number, .. } = gone.state {
                self.waiting.insert(number, gone.listed.mounting.clone());
                work.push(Work::Abandon { number });
            }
            let was_selected = matches!(
                self.selection(),
                Selected::Drive(mounting) if *mounting == gone.listed.mounting
            );
            // A folder that was being read when the drive went was cut short, like a scan.
            if let Some(browse) = self
                .browse
                .take_if(|browse| browse.mounting == gone.listed.mounting)
                && let Some(number) = browse.running()
            {
                work.push(Work::StopRead { number });
                during_scan = true;
            }
            if was_selected {
                self.ghost = Some(Ghost {
                    listed: gone.listed,
                    during_scan,
                });
                self.selected = Some(Selected::Ghost);
            }
        }
    }

    /// Chooses a drive when none is chosen, and does what Scan again asked.
    fn settle_selection(&mut self, first: bool, consume: bool, work: &mut Vec<Work>) {
        match self.selection().clone() {
            Selected::Nothing => {
                let place = self
                    .entries
                    .iter()
                    .position(|entry| entry.listed.drive.role == Role::System)
                    .or(if self.entries.is_empty() {
                        None
                    } else {
                        Some(0)
                    });
                if let Some(mounting) = place
                    .and_then(|place| self.entries.get(place))
                    .map(|entry| entry.listed.mounting.clone())
                {
                    self.selected = Some(Selected::Drive(mounting.clone()));
                    if first || consume {
                        work.extend(self.begin_scan(&mounting));
                    }
                }
            }
            Selected::Drive(mounting) => {
                if consume {
                    if let Some(entry) = self
                        .entries
                        .iter_mut()
                        .find(|entry| entry.listed.mounting == mounting)
                    {
                        entry.state = State::NotScanned;
                        entry.listed = entry.fresh.clone();
                    }
                    work.extend(self.begin_scan(&mounting));
                }
            }
            Selected::Ghost => {
                // Scan again on a drive that was plugged in again: the new mounting is the one to look at.
                let back = self.ghost.as_ref().and_then(|ghost| {
                    self.entries
                        .iter()
                        .find(|entry| entry.listed.drive.key == ghost.listed.drive.key)
                        .map(|entry| entry.listed.mounting.clone())
                });
                if let (true, Some(mounting)) = (consume, back) {
                    self.ghost = None;
                    self.selected = Some(Selected::Drive(mounting.clone()));
                    work.extend(self.begin_scan(&mounting));
                }
            }
        }
    }

    /// Is an abandoned scan of this mounting still running?
    fn is_waiting(&self, mounting: &Mounting) -> bool {
        self.waiting.values().any(|waited| waited == mounting)
    }

    fn begin_scan(&mut self, mounting: &Mounting) -> Option<Work> {
        if self.is_waiting(mounting) {
            return None;
        }
        let number = self.next_number();
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.listed.mounting == *mounting)?;
        if !can_scan(&entry.listed.drive) || !matches!(entry.state, State::NotScanned) {
            self.numbers -= 1;
            return None;
        }
        entry.state = State::Scanning {
            number,
            progress: Progress {
                entries: 0,
                bytes: 0,
            },
            seconds: 0,
            stopping: false,
            beats: 0,
            beat_at: Duration::ZERO,
            stalled: false,
        };
        Some(Work::Scan {
            number,
            drive: Box::new(entry.listed.clone()),
        })
    }

    /// The tab: 0 is What uses space, 1 is Largest files.
    pub fn choose_tab(&mut self, index: usize) {
        self.tab = index.min(1);
    }

    pub fn largest_type(&mut self, index: usize) {
        match largest_of(&self.entries, self.selected.as_ref(), &self.waiting) {
            Some((id, source)) => {
                self.largest.follow(&id);
                self.largest.choose_type(index, source);
            }
            None => self.largest.choose_type(index, Source::Waiting),
        }
    }

    pub fn largest_age(&mut self, index: usize) {
        match largest_of(&self.entries, self.selected.as_ref(), &self.waiting) {
            Some((id, source)) => {
                self.largest.follow(&id);
                self.largest.choose_age(index, source);
            }
            None => self.largest.choose_age(index, Source::Waiting),
        }
    }

    pub fn largest_clear(&mut self) {
        self.largest.clear_filters();
    }

    pub fn largest_click(&mut self, index: usize) {
        if let Some((id, source)) = largest_of(&self.entries, self.selected.as_ref(), &self.waiting)
        {
            self.largest.follow(&id);
            self.largest.click(index, source);
        }
    }

    pub fn largest_key(&mut self, key: BrowseKey) {
        if let Some((id, source)) = largest_of(&self.entries, self.selected.as_ref(), &self.waiting)
        {
            self.largest.follow(&id);
            self.largest.key(key, source);
        }
    }

    /// The folder Open folder shows now: for the selected row of the folder being browsed, or of Largest files. `None`
    /// when nothing is selected.
    pub fn open_target(&self) -> Option<Vec<u8>> {
        if let Some(browse) = &self.browse {
            return browse.open_target();
        }
        if self.tab != 1 {
            return None;
        }
        let (id, source) = largest_of(&self.entries, self.selected.as_ref(), &self.waiting)?;
        self.largest.open_target(&id, source)
    }

    /// The list was scrolled to `offset` and shows `visible` pixels.
    pub fn largest_scrolled(&mut self, offset: f32, visible: f32) {
        self.largest.scrolled(offset, visible);
    }

    fn selected_entry(&self) -> Option<&Entry> {
        match self.selection() {
            Selected::Drive(mounting) => self
                .entries
                .iter()
                .find(|entry| entry.listed.mounting == *mounting),
            _ => None,
        }
    }

    fn select_mounting(&mut self, mounting: Mounting) -> Vec<Work> {
        self.ghost = None;
        self.browse = None;
        self.overlay = None;
        self.selected = Some(Selected::Drive(mounting.clone()));
        self.largest.forget();
        self.begin_scan(&mounting).into_iter().collect()
    }

    /// A button.
    pub fn press(&mut self, press: Press) -> Vec<Work> {
        match press {
            Press::OpenCleanUp => vec![Work::OpenCleanUp],
            Press::BrowseHome | Press::BrowseRoot | Press::BrowseTop => self.start_browse(press),
            Press::Close => {
                self.overlay = None;
                Vec::new()
            }
            Press::Technical => {
                self.technical = !self.technical;
                Vec::new()
            }
            Press::DontSee => {
                self.overlay = Some(Overlay::Help);
                Vec::new()
            }
            Press::Why => {
                if matches!(
                    self.selected_entry().map(|e| &e.state),
                    Some(State::Done(_))
                ) {
                    self.overlay = Some(Overlay::Why);
                }
                Vec::new()
            }
            Press::Stop => self.stop_pressed(),
            Press::ShowSystemDisk => {
                let system = self
                    .entries
                    .iter()
                    .find(|entry| entry.listed.drive.role == Role::System)
                    .map(|entry| entry.listed.mounting.clone());
                system.map_or_else(Vec::new, |mounting| self.select_mounting(mounting))
            }
            Press::ScanAgain => {
                if matches!(
                    self.selected_entry().map(|entry| &entry.state),
                    Some(State::Scanning { .. })
                ) {
                    return Vec::new();
                }
                self.overlay = None;
                self.rescan = true;
                match self.listing {
                    Some(flight) if flight.retry => Vec::new(),
                    Some(_) => {
                        self.want_retry = true;
                        Vec::new()
                    }
                    None => vec![self.issue_list(true)],
                }
            }
        }
    }

    /// Stop, or Stop waiting when the scan is not answering (the same button).
    fn stop_pressed(&mut self) -> Vec<Work> {
        let Some(Selected::Drive(mounting)) = self.selected.clone() else {
            return Vec::new();
        };
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.listed.mounting == mounting)
        else {
            return Vec::new();
        };
        match &mut entry.state {
            State::Scanning {
                number,
                stalled: true,
                ..
            } => {
                let number = *number;
                entry.state = State::NotScanned;
                self.waiting.insert(number, mounting);
                vec![Work::Abandon { number }]
            }
            State::Scanning {
                number,
                stopping: stopping @ false,
                ..
            } => {
                *stopping = true;
                vec![Work::Stop { number: *number }]
            }
            _ => Vec::new(),
        }
    }

    /// A drive button, by its place among the buttons shown.
    pub fn select(&mut self, index: usize) -> Vec<Work> {
        let Some(mounting) = self
            .entries
            .get(index)
            .map(|entry| entry.listed.mounting.clone())
        else {
            return Vec::new();
        };
        self.select_mounting(mounting)
    }

    /// The thread of an abandoned scan has ended: that mounting may be scanned again.
    pub fn waiting_ended(&mut self, number: u64) {
        self.waiting.remove(&number);
    }

    /// What a running scan has counted, its heartbeat, and how long it has run.
    pub fn progress(&mut self, number: u64, progress: Progress, beats: u64, now: Duration) {
        for entry in &mut self.entries {
            if let State::Scanning {
                number: running,
                progress: shown,
                seconds,
                beats: last,
                beat_at,
                stalled,
                ..
            } = &mut entry.state
                && *running == number
            {
                *shown = progress;
                *seconds = now.as_secs();
                if *last != beats {
                    *last = beats;
                    *beat_at = now;
                }
                *stalled = now.saturating_sub(*beat_at) >= STALL_AFTER;
            }
        }
    }

    pub fn finished(&mut self, number: u64, result: DriveResult) -> Vec<Work> {
        for entry in &mut self.entries {
            if matches!(entry.state, State::Scanning { number: running, .. } if running == number) {
                self.largest.forget();
                entry.state = match result {
                    DriveResult::Done(report) => State::Done(Box::new(report)),
                    DriveResult::Gone => State::Gone,
                    DriveResult::Failed => State::Failed,
                };
                break;
            }
        }
        Vec::new()
    }

    /// The numbers of the scans that run, to stop them when the app closes.
    pub fn running(&self) -> Vec<u64> {
        self.entries
            .iter()
            .filter_map(|entry| match entry.state {
                State::Scanning { number, .. } => Some(number),
                _ => None,
            })
            .collect()
    }

    /// `finished`, with the time of day the scan ended (for "Folder sizes are from the scan at 15:40.").
    pub fn finished_at(&mut self, number: u64, result: DriveResult, at: String) -> Vec<Work> {
        if let Some(entry) = self.entries.iter_mut().find(
            |entry| matches!(entry.state, State::Scanning { number: running, .. } if running == number),
        ) {
            entry.done_at = at;
        }
        self.finished(number, result)
    }

    /// Where a drive's own browsing starts: `/` for the system disk, the mount that holds the home folder for a
    /// drive of its own that holds it, otherwise its first mount (the shortest path).
    fn top_of(drive: &Drive, home: Option<&Path>) -> PathBuf {
        let mut points: Vec<&Path> = drive
            .mounts
            .iter()
            .map(|mount| mount.mount.point.as_path())
            .collect();
        points.sort_by_key(|point| (point.as_os_str().len(), point.to_path_buf()));
        let holding_home = home.and_then(|home| {
            points
                .iter()
                .filter(|point| home.starts_with(point))
                .max_by_key(|point| point.as_os_str().len())
        });
        let found = match drive.role {
            Role::System => Some(PathBuf::from("/")),
            Role::Home => holding_home
                .or(points.first())
                .map(|point| point.to_path_buf()),
            Role::Other => points.first().map(|point| point.to_path_buf()),
        };
        found.unwrap_or_else(|| PathBuf::from("/"))
    }

    /// Browse on a group row, or "Browse everything from /".
    fn start_browse(&mut self, press: Press) -> Vec<Work> {
        if self.browse.is_some() {
            return Vec::new();
        }
        let Some(entry) = self.selected_entry() else {
            return Vec::new();
        };
        if !matches!(entry.state, State::Done(_)) {
            return Vec::new();
        }
        let drive = &entry.listed.drive;
        let top = Self::top_of(drive, self.home.as_deref());
        let folder = match press {
            Press::BrowseHome => self.home.clone(),
            Press::BrowseRoot => Some(PathBuf::from("/")),
            _ => Some(top.clone()),
        };
        let Some(folder) = folder else {
            return Vec::new();
        };
        let base = if drive.role == Role::System {
            PathBuf::from("/")
        } else {
            top
        };
        let (mounting, name) = (entry.listed.mounting.clone(), drive.name.clone());
        let roots = drive
            .mounts
            .iter()
            .map(|mount| mount.mount.point.clone())
            .collect();
        let number = self.next_number();
        let (browsing, steps) = Browsing::new(mounting, name, base, roots, folder, number);
        self.overlay = None;
        self.browse = Some(browsing);
        self.work_of(steps)
    }

    /// What the reader needs for `folder`, from the browsed drive's finished scan.
    fn read_ask(&self, folder: &Path) -> Option<ReadAsk> {
        let browse = self.browse.as_ref()?;
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.listed.mounting == browse.mounting)?;
        let State::Done(report) = &entry.state else {
            return None;
        };
        let drives = self
            .entries
            .iter()
            .map(|entry| {
                let points = entry
                    .listed
                    .drive
                    .mounts
                    .iter()
                    .map(|mount| mount.mount.point.clone())
                    .collect();
                (entry.listed.drive.key.clone(), points)
            })
            .collect();
        let mount_sizes = report
            .mounts
            .iter()
            .filter_map(|found| {
                let point = &found.mount.mount.point;
                mount_size(report, point).map(|size| (point.clone(), size))
            })
            .collect();
        Some(ReadAsk {
            drive: entry.listed.drive.clone(),
            folder: folder.to_path_buf(),
            known: known_children(report, folder),
            mount_sizes,
            same: report.same.clone(),
            skips: report.skips.clone(),
            left_out: self.left_out.clone(),
            drives,
            pin: browse.pin.clone(),
        })
    }

    /// The read of `folder`, unless an older one of it has not ended: then browsing waits.
    fn start_read(&mut self, number: u64, folder: &Path) -> Option<Work> {
        let mounting = self.browse.as_ref()?.mounting.clone();
        if self
            .unended
            .values()
            .any(|(on, read)| *on == mounting && read == folder)
        {
            if let Some(browse) = self.browse.as_mut() {
                browse.wait();
            }
            return None;
        }
        let ask = Box::new(self.read_ask(folder)?);
        self.unended
            .insert(number, (mounting, folder.to_path_buf()));
        Some(Work::Read { number, ask })
    }

    /// What browsing asked for, as work for the glue.
    fn work_of(&mut self, steps: Vec<Step>) -> Vec<Work> {
        let mut work = Vec::new();
        for step in steps {
            match step {
                Step::Read { number, folder } => work.extend(self.start_read(number, &folder)),
                Step::Stop(number) => work.push(Work::StopRead { number }),
                Step::Leave => self.browse = None,
                Step::OtherDrive(key) => {
                    self.browse = None;
                    let mounting = self
                        .entries
                        .iter()
                        .find(|entry| entry.listed.drive.key == key)
                        .map(|entry| entry.listed.mounting.clone());
                    if let Some(mounting) = mounting {
                        work.extend(self.select_mounting(mounting));
                    }
                }
            }
        }
        work
    }

    /// Runs `ask` on the browsing state, with a fresh number for a read it may start.
    fn browsing(&mut self, ask: impl FnOnce(&mut Browsing, u64) -> Vec<Step>) -> Vec<Work> {
        let number = self.next_number();
        let steps = match self.browse.as_mut() {
            Some(browse) => ask(browse, number),
            None => return Vec::new(),
        };
        self.work_of(steps)
    }

    pub fn browse_click(&mut self, index: usize) {
        if let Some(browse) = self.browse.as_mut() {
            browse.click(index);
        }
    }

    pub fn browse_double(&mut self, index: usize) -> Vec<Work> {
        self.browsing(|browse, number| browse.double(index, number))
    }

    /// The arrow of a row: opens that row.
    pub fn browse_open(&mut self, index: usize) -> Vec<Work> {
        self.browsing(|browse, number| browse.open_index(index, number))
    }

    pub fn browse_key(&mut self, key: BrowseKey) -> Vec<Work> {
        self.browsing(|browse, number| browse.key(key, number))
    }

    pub fn browse_press(&mut self, press: BrowsePress) -> Vec<Work> {
        self.browsing(|browse, number| browse.press(press, number))
    }

    /// A part of the path at the top.
    pub fn browse_crumb(&mut self, depth: usize) -> Vec<Work> {
        self.browsing(|browse, number| browse.crumb(depth, number))
    }

    /// The list was scrolled by the person (pixels, positive is down).
    pub fn browse_scrolled(&mut self, offset: f32) {
        if let Some(browse) = self.browse.as_mut() {
            browse.scrolled(offset);
        }
    }

    /// The visible height of the list changed.
    pub fn browse_resized(&mut self, visible: f32) {
        if let Some(browse) = self.browse.as_mut() {
            browse.resized(visible);
        }
    }

    /// What a folder read said.
    pub fn read_event(&mut self, number: u64, event: ReadEvent) -> Vec<Work> {
        if matches!(event, ReadEvent::Ended(_)) {
            self.trash.folder_read();
        }
        // The thread of this read has ended: whoever waited for its folder can have it now.
        let ended = match event {
            ReadEvent::Ended(_) => self.unended.remove(&number),
            _ => None,
        };
        let Some(browse) = self.browse.as_mut() else {
            return Vec::new();
        };
        if let Some((mounting, folder)) = ended
            && browse.mounting == mounting
            && let Some(waiting) = browse.resume(&folder)
        {
            return self.start_read(waiting, &folder).into_iter().collect();
        }
        if browse.event(number, event) == Outcome::DriveGone
            && let Some(browse) = self.browse.take()
            && let Some(entry) = self
                .entries
                .iter()
                .find(|entry| entry.listed.mounting == browse.mounting)
        {
            // The read did not finish: the drive was pulled out while it was read.
            self.ghost = Some(Ghost {
                listed: entry.listed.clone(),
                during_scan: true,
            });
            self.selected = Some(Selected::Ghost);
        }
        Vec::new()
    }

    /// The view, with dates written in the local time zone.
    pub fn view(&self) -> StorageView {
        self.view_in(&chrono::Local)
    }

    /// The view, with dates written in `zone`.
    pub fn view_in<Tz: chrono::TimeZone>(&self, zone: &Tz) -> StorageView {
        let mut view = self.drives_view_in(zone);
        view.trash = self.trash_view();
        view
    }

    fn drives_view_in<Tz: chrono::TimeZone>(&self, zone: &Tz) -> StorageView {
        let mut view = StorageView {
            loading: !self.started,
            technical_link: if self.technical {
                "Hide technical details"
            } else {
                "Show technical details"
            }
            .to_string(),
            ..StorageView::default()
        };
        if !self.started {
            return view;
        }
        if let Some(browse) = &self.browse {
            let done_at = self
                .entries
                .iter()
                .find(|entry| entry.listed.mounting == browse.mounting)
                .map_or("", |entry| entry.done_at.as_str());
            view.browse = Some(browse.view(zone, done_at));
            return view;
        }
        let selected_mounting = match self.selection() {
            Selected::Drive(mounting) => Some(mounting),
            _ => None,
        };
        if let Some((id, source)) = largest_of(&self.entries, self.selected.as_ref(), &self.waiting)
        {
            view.tabs = true;
            view.tab = self.tab;
            if self.tab == 1 {
                let done_at = self
                    .selected_entry()
                    .map_or("", |entry| entry.done_at.as_str());
                view.largest = Some(self.largest.view(&id, source, zone, done_at));
            }
        }
        view.drives = self
            .entries
            .iter()
            .map(|entry| {
                let drive = &entry.listed.drive;
                let selected = selected_mounting == Some(&entry.listed.mounting);
                DriveButton {
                    name: drive.name.clone(),
                    detail: drive_detail(drive),
                    selected,
                    usb: drive.usb,
                    label: drive_label(drive, selected),
                }
            })
            .collect();
        let system_there = self
            .entries
            .iter()
            .any(|entry| entry.listed.drive.role == Role::System);
        let mut report = None;
        match (self.selection(), self.ghost.as_ref()) {
            (Selected::Ghost, Some(ghost)) => {
                view.cards.push(gone_card(
                    &ghost.listed.drive.name,
                    ghost.during_scan,
                    system_there && ghost.listed.drive.role != Role::System,
                ));
            }
            (Selected::Drive(_), _) => {
                if let Some(entry) = self.selected_entry() {
                    report = self.show_entry(&mut view, entry, system_there);
                }
            }
            _ => {
                if self.entries.is_empty() {
                    view.cards.push(no_drives_card());
                }
            }
        }
        view.overlay = match self.overlay {
            Some(Overlay::Help) => Some(help_card()),
            Some(Overlay::Why) => report.map(|report| {
                let unreadable = report
                    .mounts
                    .iter()
                    .filter_map(|mount| mount.scan.as_ref().ok())
                    .map(|scan| scan.unreadable)
                    .sum();
                why_card(
                    report.groups.not_counted.unwrap_or(0),
                    report.groups.partial,
                    unreadable,
                )
            }),
            None => None,
        };
        if self.technical {
            view.technical = match self.selected_entry() {
                Some(entry) => {
                    let report = match &entry.state {
                        State::Done(report) => Some(&**report),
                        _ => None,
                    };
                    technical_lines(&entry.listed.drive, report, &self.left_out)
                }
                None => left_out_lines(&self.left_out),
            };
            if view.technical.is_empty() {
                view.technical = vec!["Nothing to add: every mount is shown.".to_string()];
            }
        }
        view
    }

    /// Fills the view for the selected drive. Gives the report when there is one.
    fn show_entry<'a>(
        &self,
        view: &mut StorageView,
        entry: &'a Entry,
        system_there: bool,
    ) -> Option<&'a DriveReport> {
        let drive = &entry.listed.drive;
        if !drive.answered && !self.is_waiting(&entry.listed.mounting) {
            view.cards.push(not_answering_card(&drive.name));
            return None;
        }
        let space = drive.space.unwrap_or_default();
        let mut panel = Panel {
            available: storage_size(space.available),
            of_total: format!("available of {}", storage_size(total_of(space))),
            ..Panel::default()
        };
        // Before "isn't answering": the old scan's thread is what is being waited for.
        if matches!(entry.state, State::NotScanned) && self.is_waiting(&entry.listed.mounting) {
            panel.button = Some((Press::ScanAgain, "Scan".to_string(), false));
            panel.notice = "Tidewise is still waiting for this drive.".to_string();
            panel.bar = crate::storage_view::used_bar(space);
            view.panel = Some(panel);
            return None;
        }
        match &entry.state {
            State::Gone => {
                view.cards.push(gone_card(
                    &drive.name,
                    true,
                    system_there && drive.role != Role::System,
                ));
                None
            }
            State::Failed => {
                view.cards.push(failed_card(self.technical));
                None
            }
            State::NotScanned if drive.unverified => {
                panel.button = Some((Press::ScanAgain, "Scan again".to_string(), true));
                panel.notice =
                    "Tidewise doesn't measure folders on this kind of drive yet.".to_string();
                panel.bar = crate::storage_view::used_bar(space);
                view.panel = Some(panel);
                None
            }
            // Selected, answering, and no scan has been asked for (a drive that appeared later): what the drive says
            // about itself, and a button that starts the scan.
            State::NotScanned => {
                panel.button = Some((Press::ScanAgain, "Scan".to_string(), true));
                panel.bar = crate::storage_view::used_bar(space);
                view.panel = Some(panel);
                None
            }
            State::Scanning {
                progress,
                seconds,
                stopping,
                stalled,
                ..
            } => {
                panel.button = Some(if *stalled {
                    (Press::Stop, "Stop waiting".to_string(), true)
                } else if *stopping {
                    (Press::Stop, "Stopping\u{2026}".to_string(), false)
                } else {
                    (Press::Stop, "Stop".to_string(), true)
                });
                if *stalled {
                    panel.notice = format!(
                        "{} isn't answering. It may be asleep, busy or disconnected. Nothing was changed.",
                        drive.name
                    );
                }
                panel.bar = scanning_bar(progress.bytes, space);
                panel.progress = format!(
                    "{} items looked at \u{b7} {seconds} s",
                    count(progress.entries)
                );
                panel.scan_notes = vec![
                    "You can use the rest of Tidewise meanwhile. Nothing is changed by looking."
                        .to_string(),
                ];
                // Not while it does not answer: its thread may hold a folder open, and the eject would fail.
                if drive.usb && !*stalled {
                    panel
                        .scan_notes
                        .push("Stop the scan before you eject this drive.".to_string());
                }
                view.panel = Some(panel);
                None
            }
            State::Done(report) => {
                panel.button = Some((Press::ScanAgain, "Scan again".to_string(), true));
                if report.stopped {
                    panel.notice =
                        "You stopped the scan. Sizes that say \u{201c}at least\u{201d} are \
                                    only part of the total. Nothing was changed."
                            .to_string();
                }
                if drive.btrfs {
                    panel.note = btrfs_note(report.groups.counted_over_used);
                }
                panel.bar = done_bar(&report.groups, space);
                view.rows = group_rows(&report.groups, drive.role);
                if drive.role == Role::System {
                    view.browse_all = button(Press::BrowseRoot, "Browse everything from /");
                }
                if had_read_errors(report) {
                    view.cards.push(failed_card(self.technical));
                }
                view.panel = Some(panel);
                Some(report)
            }
        }
    }
}

/// The drive reported errors, or a mount could not be opened for a reason other than permission.
fn had_read_errors(report: &DriveReport) -> bool {
    report.mounts.iter().any(|mount| match &mount.scan {
        Ok(scan) => scan.io_errors > 0 || scan.other_errors > 0,
        Err(Refused::Unreadable(std::io::ErrorKind::PermissionDenied)) => false,
        Err(_) => !mount.gone,
    })
}

fn button(press: Press, text: &str) -> Option<(Press, String)> {
    Some((press, text.to_string()))
}

fn gone_card(name: &str, during_scan: bool, other_system_disk: bool) -> Card {
    let (primary, secondary) = if other_system_disk {
        (
            button(Press::ShowSystemDisk, "Show the system disk"),
            button(Press::ScanAgain, "Scan again"),
        )
    } else {
        (button(Press::ScanAgain, "Scan again"), None)
    };
    // With no scan running the drive was most likely ejected; during a scan it may have been pulled out.
    let (title, body) = if during_scan {
        (
            format!("{name} was disconnected"),
            "The scan didn't finish, so its sizes were thrown away. Tidewise only read from the drive. \
             Plug it in, open it in your file manager, then scan again."
                .to_string(),
        )
    } else {
        (
            format!("{name} was removed"),
            "Its sizes are no longer shown. Tidewise only read from the drive.".to_string(),
        )
    };
    Card {
        title,
        body: vec![body],
        primary,
        secondary,
        link: None,
    }
}

fn failed_card(technical_open: bool) -> Card {
    Card {
        title: "Tidewise couldn't read this drive".to_string(),
        body: vec![
            "The drive reported an error while it was being read. Nothing was changed. If this keeps \
             happening, copy what matters to you to another drive."
                .to_string(),
        ],
        primary: button(Press::ScanAgain, "Scan again"),
        secondary: None,
        link: button(
            Press::Technical,
            if technical_open {
                "Hide technical details"
            } else {
                "Show technical details"
            },
        ),
    }
}

fn not_answering_card(name: &str) -> Card {
    Card {
        title: format!("{name} isn't answering"),
        body: vec![
            "This drive didn't answer within 2 seconds. Nothing was changed. Check it is plugged in, \
             then press Scan again."
                .to_string(),
        ],
        primary: button(Press::ScanAgain, "Scan again"),
        ..Card::default()
    }
}

fn no_drives_card() -> Card {
    Card {
        title: "Tidewise found no drives to show".to_string(),
        body: vec![HELP_BODY.to_string()],
        primary: button(Press::ScanAgain, "Scan again"),
        ..Card::default()
    }
}

const HELP_BODY: &str = "Not seeing a drive? Open it once in your file manager, then press Scan again. Phones \
                         can't be shown yet.";

fn help_card() -> Card {
    Card {
        title: "A drive is plugged in but not in the list".to_string(),
        body: vec![HELP_BODY.to_string()],
        primary: button(Press::Close, "Close"),
        ..Card::default()
    }
}

mod trash;
pub use trash::TrashPace;

#[cfg(test)]
mod browse_tests;
#[cfg(test)]
mod largest_tests;
#[cfg(test)]
mod trash_tests;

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

    pub(super) const GB: u64 = 1_000_000_000;

    pub(super) fn key(n: u32) -> DriveKey {
        DriveKey::Device((8, n))
    }

    pub(super) fn details(point: &str, fstype: &str, id: u64) -> MountDetails {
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

    pub(super) fn drive(n: u32, role: Role, name: &str) -> Drive {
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

    pub(super) fn with(drive: Drive, token: u64) -> ListedDrive {
        let mounting = Mounting {
            key: drive.key.clone(),
            token: MountToken::Unique(token),
            fstype: "ext4".to_string(),
        };
        ListedDrive { drive, mounting }
    }

    pub(super) fn system() -> ListedDrive {
        with(drive(1, Role::System, "System disk"), 100)
    }

    pub(super) fn backup() -> ListedDrive {
        with(drive(2, Role::Other, "Backup drive"), 200)
    }

    pub(super) fn stick(name: &str, token: u64) -> ListedDrive {
        let mut stick = drive(5, Role::Other, name);
        stick.usb = true;
        with(stick, token)
    }

    pub(super) fn listed(drives: Vec<ListedDrive>) -> Listed {
        Listed {
            drives,
            left_out: Vec::new(),
            home: None,
        }
    }

    pub(super) fn list_number(work: &[Work]) -> u64 {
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
    pub(super) fn scans(work: &[Work]) -> Vec<(u64, DriveKey)> {
        work.iter()
            .filter_map(|work| match work {
                Work::Scan { number, drive } => Some((*number, drive.drive.key.clone())),
                _ => None,
            })
            .collect()
    }

    pub(super) fn stops(work: &[Work]) -> Vec<u64> {
        work.iter()
            .filter_map(|work| match work {
                Work::Stop { number } => Some(*number),
                _ => None,
            })
            .collect()
    }

    pub(super) fn abandons(work: &[Work]) -> Vec<u64> {
        work.iter()
            .filter_map(|work| match work {
                Work::Abandon { number } => Some(*number),
                _ => None,
            })
            .collect()
    }

    /// Opens the screen and answers the first list. Returns the model and the work the list led to.
    pub(super) fn opened_with(drives: Vec<ListedDrive>) -> (StorageModel, Vec<Work>) {
        let mut model = StorageModel::new();
        let number = list_number(&model.opened());
        let work = model.listed(number, listed(drives), b"mounts 1".to_vec());
        (model, work)
    }

    /// A model with the system disk scanned and finished, and a backup drive beside it.
    pub(super) fn two_drives_done() -> StorageModel {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        let (number, _) = scans(&work)[0].clone();
        model.finished(number, DriveResult::Done(report(false, false)));
        model
    }

    pub(super) fn report(stopped: bool, partial: bool) -> DriveReport {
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
            skips: Vec::new(),
            stopped,
            largest: Default::default(),
        }
    }

    pub(super) fn names(model: &StorageModel) -> Vec<String> {
        model.view().drives.iter().map(|d| d.name.clone()).collect()
    }

    pub(super) fn selected(model: &StorageModel) -> Vec<String> {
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
            1,
            Duration::from_secs(18),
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
            1,
            Duration::from_secs(9),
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
            largest: Default::default(),
        }
    }

    #[test]
    fn only_a_finished_system_disk_offers_to_browse_everything_from_the_root() {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        // While the scan runs there is nothing to browse.
        assert_eq!(model.view().browse_all, None);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(false, false)));
        assert_eq!(
            model.view().browse_all,
            Some((Press::BrowseRoot, "Browse everything from /".to_string()))
        );
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Done(report(false, false)));
        assert_eq!(model.view().browse_all, None);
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
        assert_eq!(abandons(&work), [number]);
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
    fn a_selected_drive_that_vanishes_with_no_scan_running_was_removed() {
        let mut model = two_drives_done();
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Done(report(false, false)));
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        let card = &model.view().cards[0];
        assert_eq!(card.title, "Backup drive was removed");
        assert_eq!(
            card.body,
            ["Its sizes are no longer shown. Tidewise only read from the drive."]
        );
        assert_eq!(
            card.primary,
            Some((Press::ShowSystemDisk, "Show the system disk".to_string()))
        );
    }

    #[test]
    fn a_removed_drive_with_no_other_system_disk_offers_scan_again() {
        let (mut model, work) = opened_with(vec![backup()]);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(false, false)));
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        model.listed(again, listed(vec![]), b"mounts 2".to_vec());
        let card = &model.view().cards[0];
        assert_eq!(card.title, "Backup drive was removed");
        assert_eq!(
            card.primary,
            Some((Press::ScanAgain, "Scan again".to_string()))
        );
    }

    #[test]
    fn a_drive_that_is_not_selected_just_goes() {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        let first = scans(&work)[0].0;
        let second = scans(&model.select(1))[0].0;
        model.select(0);
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        assert_eq!(abandons(&work), [second]);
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
        assert_eq!(abandons(&work), [number]);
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
        // The stuck drive is the selected one: Scan again is offered for it (the system disk is still scanning).
        model.select(1);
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
        let number = scans(&model.select(1))[0].0;
        model.finished(number, DriveResult::Done(report(false, false)));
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

    #[test]
    fn a_drive_that_appears_later_is_selected_not_scanned_and_offers_scan() {
        let (mut model, _) = opened_with(vec![]);
        let work = model.mounts_changed(b"mounts 2");
        let number = list_number(&work);
        let work = model.listed(number, listed(vec![system()]), b"mounts 2".to_vec());
        assert!(scans(&work).is_empty(), "no scan starts by itself");
        let panel = model.view().panel.expect("a panel");
        assert_eq!(
            panel.button,
            Some((Press::ScanAgain, "Scan".to_string(), true))
        );
        assert_eq!(panel.progress, "", "nothing was looked at");
        assert!(panel.scan_notes.is_empty());
        // The bar is used, kept and available, not the scanning greys.
        assert!(
            panel
                .bar
                .parts
                .iter()
                .all(|part| part.colour != Colour::StillLooking
                    && part.colour != Colour::CountedSoFar)
        );
        assert_eq!(panel.bar.legend[0].name, "Used");
        assert!(
            panel.bar.words.contains("Used 319 GB"),
            "{}",
            panel.bar.words
        );
        // Pressing it starts the scan.
        let work = model.press(Press::ScanAgain);
        let number = list_number(&work);
        let work = model.listed(number, listed(vec![system()]), b"mounts 2".to_vec());
        assert_eq!(scans(&work).len(), 1);
    }

    // ---- a drive that stops answering (WBS 9.11), with a clock the test sets ----

    /// One progress reading: the heartbeat count, and the time since the scan began.
    fn reading(model: &mut StorageModel, number: u64, beats: u64, millis: u64) {
        let progress = Progress {
            entries: 5,
            bytes: 5,
        };
        model.progress(number, progress, beats, Duration::from_millis(millis));
    }

    fn panel(model: &StorageModel) -> Panel {
        model.view().panel.expect("a panel")
    }

    const QUIET: &str =
        "System disk isn't answering. It may be asleep, busy or disconnected. Nothing was changed.";

    fn stop_waiting() -> Option<(Press, String, bool)> {
        Some((Press::Stop, "Stop waiting".to_string(), true))
    }

    #[test]
    fn fifteen_seconds_without_a_heartbeat_say_the_drive_is_not_answering() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        reading(&mut model, number, 7, 1_000);
        reading(&mut model, number, 7, 15_900);
        assert_eq!(panel(&model).notice, "");
        assert_eq!(
            panel(&model).button,
            Some((Press::Stop, "Stop".to_string(), true))
        );
        reading(&mut model, number, 7, 16_000);
        assert_eq!(panel(&model).notice, QUIET);
        assert_eq!(panel(&model).button, stop_waiting());
        // The drive answers: the note goes and the scan carries on.
        reading(&mut model, number, 8, 16_250);
        assert_eq!(panel(&model).notice, "");
        assert_eq!(
            panel(&model).button,
            Some((Press::Stop, "Stop".to_string(), true))
        );
        // And the fifteen seconds start again.
        reading(&mut model, number, 8, 31_000);
        assert_eq!(panel(&model).notice, "");
        reading(&mut model, number, 8, 31_250);
        assert_eq!(panel(&model).notice, QUIET);
    }

    #[test]
    fn a_scan_that_never_beat_is_quiet_from_its_start() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        reading(&mut model, number, 0, 14_999);
        assert_eq!(panel(&model).notice, "");
        reading(&mut model, number, 0, 15_000);
        assert_eq!(panel(&model).notice, QUIET);
    }

    #[test]
    fn stopping_with_no_heartbeat_offers_to_stop_waiting() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        reading(&mut model, number, 3, 1_000);
        assert_eq!(model.press(Press::Stop), [Work::Stop { number }]);
        reading(&mut model, number, 3, 15_000);
        assert_eq!(
            panel(&model).button,
            Some((Press::Stop, "Stopping\u{2026}".to_string(), false))
        );
        reading(&mut model, number, 3, 16_000);
        assert_eq!(panel(&model).notice, QUIET);
        assert_eq!(panel(&model).button, stop_waiting());
        assert_eq!(model.press(Press::Stop), [Work::Abandon { number }]);
    }

    /// The system disk, abandoned after fifteen quiet seconds; the scan's number.
    fn abandoned(model: &mut StorageModel, number: u64) {
        reading(model, number, 3, 1_000);
        reading(model, number, 3, 20_000);
        assert_eq!(model.press(Press::Stop), [Work::Abandon { number }]);
    }

    /// Scan again, with the list it asks for answered. Returns the work the list led to.
    fn scan_again(model: &mut StorageModel, drives: Vec<ListedDrive>) -> Vec<Work> {
        let number = list_number(&model.press(Press::ScanAgain));
        model.listed(number, listed(drives), b"mounts 9".to_vec())
    }

    fn assert_still_waiting(model: &StorageModel) {
        let view = model.view();
        assert!(view.rows.is_empty() && view.cards.is_empty());
        let panel = view.panel.expect("a panel");
        assert_eq!(panel.notice, "Tidewise is still waiting for this drive.");
        assert_eq!(
            panel.button,
            Some((Press::ScanAgain, "Scan".to_string(), false))
        );
        assert_eq!(panel.progress, "");
        assert!(panel.scan_notes.is_empty());
    }

    #[test]
    fn stop_waiting_leaves_at_once_and_the_late_result_is_ignored() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        abandoned(&mut model, number);
        assert_still_waiting(&model);
        assert!(model.running().is_empty());
        model.finished(number, DriveResult::Done(report(false, false)));
        assert_still_waiting(&model);
    }

    fn largest_card(model: &StorageModel) -> crate::storage_largest::LargestCard {
        model.view().largest.expect("the tab").card.expect("a card")
    }

    #[test]
    fn largest_files_of_a_drive_that_failed_offers_the_scan_the_other_tab_offers() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        model.choose_tab(1);
        // While the scan runs it says to wait.
        assert_eq!(
            largest_card(&model).title,
            "Largest files appear when the scan has finished."
        );
        model.finished(number, DriveResult::Failed);
        let card = largest_card(&model);
        assert_eq!(
            card.title,
            "Scan this drive first to see its largest files."
        );
        assert_eq!(card.button.as_deref(), Some("Scan"));
        assert!(card.scan);
        // The button is the other tab's: the same press, with the same answer.
        let again = model.press(Press::ScanAgain);
        assert!(again.iter().any(|work| matches!(work, Work::List { .. })));
    }

    #[test]
    fn largest_files_of_a_drive_whose_old_scan_is_waited_for_has_no_button() {
        let (mut model, work) = opened_with(vec![system()]);
        let number = scans(&work)[0].0;
        abandoned(&mut model, number);
        model.choose_tab(1);
        let card = largest_card(&model);
        assert_eq!(card.title, "Tidewise is still waiting for this drive.");
        assert_eq!(card.button, None);
        model.waiting_ended(number);
        assert_eq!(
            largest_card(&model).title,
            "Scan this drive first to see its largest files."
        );
    }

    #[test]
    fn a_drive_is_not_scanned_again_while_its_old_scan_is_still_stuck() {
        let (mut model, work) = opened_with(vec![system(), backup()]);
        let number = scans(&work)[0].0;
        abandoned(&mut model, number);
        assert!(scans(&scan_again(&mut model, vec![system(), backup()])).is_empty());
        assert_still_waiting(&model);
        // The list could not get an answer from it either: it still says that it is waiting.
        let mut silent = system();
        silent.drive.answered = false;
        silent.drive.space = None;
        assert!(scans(&scan_again(&mut model, vec![silent, backup()])).is_empty());
        assert_still_waiting(&model);
        // Another drive scans as usual, and choosing this one again starts nothing.
        assert_eq!(scans(&model.select(1)).len(), 1);
        assert!(scans(&model.select(0)).is_empty());
        model.waiting_ended(number);
        let work = scan_again(&mut model, vec![system(), backup()]);
        assert_eq!(scans(&work).len(), 1);
    }

    #[test]
    fn a_stick_plugged_in_again_is_scanned_while_the_old_thread_is_still_stuck() {
        let (mut model, work) = opened_with(vec![stick("USB stick", 500)]);
        let number = scans(&work)[0].0;
        abandoned(&mut model, number);
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        model.listed(again, listed(vec![]), b"mounts 2".to_vec());
        let again = list_number(&model.mounts_changed(b"mounts 3"));
        model.listed(
            again,
            listed(vec![stick("USB stick", 900)]),
            b"mounts 3".to_vec(),
        );
        assert_eq!(scans(&model.select(0)).len(), 1);
    }

    #[test]
    fn the_note_about_ejecting_is_not_shown_while_the_drive_does_not_answer() {
        let (mut model, work) = opened_with(vec![stick("USB stick", 500)]);
        let number = scans(&work)[0].0;
        reading(&mut model, number, 3, 1_000);
        assert_eq!(panel(&model).scan_notes.len(), 2);
        reading(&mut model, number, 3, 20_000);
        assert_eq!(panel(&model).scan_notes.len(), 1);
    }

    #[test]
    fn a_drive_that_vanishes_while_its_scan_is_stuck_is_disconnected_and_the_result_is_dropped() {
        let (mut model, work) = opened_with(vec![system(), stick("USB stick", 500)]);
        model.finished(scans(&work)[0].0, DriveResult::Done(report(false, false)));
        let number = scans(&model.select(1))[0].0;
        reading(&mut model, number, 3, 1_000);
        reading(&mut model, number, 3, 20_000);
        let again = list_number(&model.mounts_changed(b"mounts 2"));
        let work = model.listed(again, listed(vec![system()]), b"mounts 2".to_vec());
        assert_eq!(abandons(&work), [number]);
        assert_eq!(model.view().cards[0].title, "USB stick was disconnected");
        model.finished(number, DriveResult::Done(report(false, false)));
        assert_eq!(model.view().cards[0].title, "USB stick was disconnected");
    }
}
