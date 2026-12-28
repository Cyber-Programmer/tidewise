//! Browsing folders in Storage (WBS 9.2b, decision 0023, amendment 9.2b): which folder is open, the way back, what is
//! selected and where the list is scrolled. It decides; `storage_browse_view` words; `storage_window` reads folders on
//! worker threads. No Slint types, no threads, no clock.
//!
//! - **What is kept:** only the open folder and the way back to it (a path, the selected name and the scroll position
//!   of each place). Going back reads the folder again and puts the selection and the scroll back.
//! - **Double-click and Enter open the item that was selected**, found by its name, never what moved under the
//!   pointer: when the rows changed between the two clicks, the second click only selects.
//! - **Scrolling:** a click selects and never moves the list. Keys move it only as far as the selected row needs.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

use tidewise_core::drives::{Drive, DriveKey, LeftOut};
use tidewise_core::folder_known::KnownSize;
use tidewise_core::folder_read::Pin;
use tidewise_core::scan_plan::{SameFiles, Skip};

use crate::open_folder::folder_to_open;
use crate::storage_browse_view::{Bar, Crumb, Row};
use crate::storage_cursor::Cursor;

/// The height of one row of the list, in pixels (`Theme.browse-row-height`; a layout test keeps them equal).
pub const ROW_HEIGHT: f32 = 52.0;

pub use crate::storage_cursor::BrowseKey;

/// A button of the browsing screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowsePress {
    Back,
    Stop,
    ReadAgain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseCard {
    /// The card of a read in progress: it shows only when reading takes a moment, and never takes the focus.
    pub busy: bool,
    pub title: String,
    pub body: Vec<String>,
    pub buttons: Vec<(BrowsePress, String)>,
}

/// The selected name, shared with the reader so a later list keeps it. Equal only to itself.
#[derive(Clone, Default)]
pub struct SharedPin(pub Pin);

impl PartialEq for SharedPin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SharedPin {}

impl std::fmt::Debug for SharedPin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedPin")
    }
}

/// Everything the glue needs to start reading a folder, besides the machine's own mount table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadAsk {
    pub drive: Drive,
    pub folder: PathBuf,
    /// The sizes the finished scan has for the folders inside, when it has them.
    pub known: Option<HashMap<Vec<u8>, KnownSize>>,
    pub mount_sizes: Vec<(PathBuf, KnownSize)>,
    pub same: Vec<SameFiles>,
    pub skips: Vec<Skip>,
    pub left_out: Vec<LeftOut>,
    /// Every listed drive and the points of its mounts.
    pub drives: Vec<(DriveKey, Vec<PathBuf>)>,
    pub pin: SharedPin,
}

/// What the browsing screen shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrowseView {
    /// The whole path at the top; the window shortens it to the room it has.
    pub crumbs: Vec<Crumb>,
    pub summary: String,
    /// The folder is being read and nothing is listed yet.
    pub reading: bool,
    /// Instead of the list: reading, empty, not there, can't read, stopped.
    pub card: Option<BrowseCard>,
    /// Above the list: a stopped read.
    pub notice: Option<BrowseCard>,
    pub rows: Vec<Row>,
    /// "and 500 smaller items".
    pub more: String,
    /// "Folder sizes are from the scan at 15:40."
    pub scan_note: String,
    pub bar: Bar,
    /// How far the list is scrolled, in pixels (positive is down).
    pub scroll: f32,
    /// Changes whenever the model moves the list; the window moves it only then.
    pub scroll_serial: u64,
    /// Changes whenever a list arrives for a folder: the list takes the keyboard focus then.
    pub focus_serial: u64,
}

// ---------------------------------------------------------------------------------------------------------------------
// The state of browsing
// ---------------------------------------------------------------------------------------------------------------------

use std::path::Path;

use chrono::TimeZone;
use tidewise_core::folder_entries::{Access, Entry, Kind, Size};
use tidewise_core::folder_places::Place;
use tidewise_core::folder_read::{Listing, ReadEnd, ReadEvent};

use crate::storage_browse_view::{bar_of, crumbs, more_line, rows_of, summary};
use crate::storage_model::Mounting;

/// What browsing asks the model to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Read {
        number: u64,
        folder: PathBuf,
    },
    Stop(u64),
    /// Back from the first place: the overview again.
    Leave,
    /// A row that is another drive: that drive on its own.
    OtherDrive(DriveKey),
}

/// What an answer from the reader means for the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// The mount or the block device vanished.
    DriveGone,
}

/// A place left behind: opened again, with its selection and scroll, when the person goes back.
#[derive(Debug, Clone, PartialEq)]
struct Back {
    folder: PathBuf,
    selected: Option<Vec<u8>>,
    scroll: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Restore {
    selected: Option<Vec<u8>>,
    scroll: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Open {
    number: u64,
    listing: Option<Listing>,
    end: Option<ReadEnd>,
    /// The person stopped it: the screen left it at once, and only its end is still listened to.
    left: bool,
    /// Not started: an older read of this folder has not ended.
    waiting: bool,
}

impl Open {
    fn new(number: u64) -> Self {
        Self {
            number,
            listing: None,
            end: None,
            left: false,
            waiting: false,
        }
    }
}

#[derive(Debug)]
pub struct Browsing {
    pub mounting: Mounting,
    drive_name: String,
    /// Where the drive's name stands in the path at the top, when the open folder is below it.
    base: PathBuf,
    /// Every mount point of the drive: the path starts at the one that holds the open folder when it is not below `base`
    /// (a "Same files as" row can lead to another mount of the same drive).
    roots: Vec<PathBuf>,
    folder: PathBuf,
    back: Vec<Back>,
    open: Open,
    /// The selection and the scroll, shared with Largest files.
    cursor: Cursor,
    /// The selected item was found to be gone.
    selected_gone: bool,
    pub pin: SharedPin,
    restore: Option<Restore>,
    /// Changes whenever a list arrives for a folder.
    focus: u64,
}

impl Browsing {
    pub fn new(
        mounting: Mounting,
        drive_name: String,
        base: PathBuf,
        roots: Vec<PathBuf>,
        folder: PathBuf,
        number: u64,
    ) -> (Self, Vec<Step>) {
        let browsing = Self {
            mounting,
            drive_name,
            base,
            roots,
            folder: folder.clone(),
            back: Vec::new(),
            open: Open::new(number),
            cursor: Cursor::new(),
            selected_gone: false,
            pin: SharedPin::default(),
            restore: None,
            focus: 1,
        };
        (browsing, vec![Step::Read { number, folder }])
    }

    /// Where the path at the top starts: the base when the open folder is below it, else the mount of the drive that
    /// holds the folder, else `/`.
    fn start(&self) -> PathBuf {
        if self.folder.starts_with(&self.base) {
            return self.base.clone();
        }
        self.roots
            .iter()
            .filter(|root| self.folder.starts_with(root))
            .max_by_key(|root| root.as_os_str().len())
            .cloned()
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The number of the read that has not ended, if one runs.
    pub fn running(&self) -> Option<u64> {
        (self.open.end.is_none() && !self.open.waiting).then_some(self.open.number)
    }

    /// The read asked for is not started yet: an older one of this folder still runs.
    pub fn wait(&mut self) {
        self.open.waiting = true;
    }

    /// The older read of `folder` has ended. The number of the read to start now, if it is the one being waited for.
    pub fn resume(&mut self, folder: &Path) -> Option<u64> {
        if !self.open.waiting || self.folder != folder {
            return None;
        }
        self.open.waiting = false;
        Some(self.open.number)
    }

    fn entries(&self) -> &[Entry] {
        self.open
            .listing
            .as_ref()
            .map_or(&[], |listing| listing.chosen.entries.as_slice())
    }

    fn set_selected(&mut self, name: Option<Vec<u8>>) {
        if let Ok(mut pinned) = self.pin.0.lock() {
            pinned.clone_from(&name);
        }
        self.cursor.select(name);
    }

    /// The names of the rows, in order: what the cursor finds a selection by.
    fn names(&self) -> Vec<&[u8]> {
        self.entries()
            .iter()
            .map(|entry| entry.name.as_slice())
            .collect()
    }

    /// Keeps the selected row in view, moving the list only as far as it needs.
    fn show_selected(&mut self) {
        let keys: Vec<Vec<u8>> = self.entries().iter().map(|e| e.name.clone()).collect();
        let refs: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
        self.cursor.show_selected(&refs, ROW_HEIGHT);
    }

    /// Starts reading `folder`, stopping the read that runs.
    fn read(&mut self, number: u64, folder: PathBuf, restore: Option<Restore>) -> Vec<Step> {
        let mut steps = Vec::new();
        if let Some(running) = self.running() {
            steps.push(Step::Stop(running));
        }
        self.folder = folder.clone();
        self.open = Open::new(number);
        self.selected_gone = false;
        self.set_selected(
            restore
                .as_ref()
                .and_then(|restore| restore.selected.clone()),
        );
        self.restore = restore;
        steps.push(Step::Read { number, folder });
        steps
    }

    /// The same folder, read again (the screen came back, or Read again was pressed).
    pub fn reload(&mut self, number: u64) -> Vec<Step> {
        let restore = Restore {
            selected: self.cursor.selected().map(<[u8]>::to_vec),
            scroll: self.cursor.scroll(),
        };
        let folder = self.folder.clone();
        self.read(number, folder, Some(restore))
    }

    pub fn scrolled(&mut self, offset: f32) {
        self.cursor.scrolled(offset);
    }

    pub fn resized(&mut self, visible: f32) {
        self.cursor.resized(visible);
    }

    pub fn click(&mut self, index: usize) {
        let names: Vec<Vec<u8>> = self.entries().iter().map(|e| e.name.clone()).collect();
        let refs: Vec<&[u8]> = names.iter().map(Vec::as_slice).collect();
        if let Some(name) = self.cursor.click(index, &refs) {
            self.selected_gone = false;
            self.set_selected(Some(name));
        }
    }

    pub fn double(&mut self, index: usize, number: u64) -> Vec<Step> {
        let safe = self.cursor.double_is_safe(index, &self.names());
        let entry = self.entries().get(index).cloned();
        match entry {
            Some(entry) if safe => self.open_entry(&entry, number),
            _ => Vec::new(),
        }
    }

    /// The arrow of a row.
    pub fn open_index(&mut self, index: usize, number: u64) -> Vec<Step> {
        let Some(entry) = self.entries().get(index).cloned() else {
            return Vec::new();
        };
        self.selected_gone = false;
        self.set_selected(Some(entry.name.clone()));
        self.open_entry(&entry, number)
    }

    /// Opens a folder, the same files somewhere else, or another drive. Nothing else opens.
    fn open_entry(&mut self, entry: &Entry, number: u64) -> Vec<Step> {
        if entry.kind != Kind::Folder || entry.access != Access::Open {
            return Vec::new();
        }
        let target = match &entry.place {
            Place::Plain => self.folder.join(std::ffi::OsStr::from_bytes(&entry.name)),
            Place::SameFiles(path) => path.clone(),
            Place::AnotherDrive(key) => {
                let mut steps = Vec::new();
                if let Some(running) = self.running() {
                    steps.push(Step::Stop(running));
                }
                steps.push(Step::OtherDrive(key.clone()));
                return steps;
            }
            Place::NotOnDisk | Place::BootFiles | Place::LeftOut(_) => return Vec::new(),
        };
        self.back.push(Back {
            folder: self.folder.clone(),
            selected: Some(entry.name.clone()),
            scroll: self.cursor.scroll(),
        });
        self.read(number, target, None)
    }

    pub fn key(&mut self, key: BrowseKey, number: u64) -> Vec<Step> {
        match key {
            BrowseKey::Back => return self.go_back(number),
            BrowseKey::Open => {
                let selected = self.cursor.selected();
                let entry = selected
                    .and_then(|name| self.entries().iter().find(|entry| entry.name == name))
                    .cloned();
                return entry.map_or_else(Vec::new, |entry| self.open_entry(&entry, number));
            }
            _ => {}
        }
        let names: Vec<Vec<u8>> = self.entries().iter().map(|e| e.name.clone()).collect();
        let refs: Vec<&[u8]> = names.iter().map(Vec::as_slice).collect();
        if let Some(name) = self.cursor.step(key, &refs, ROW_HEIGHT) {
            self.selected_gone = false;
            self.set_selected(Some(name));
        }
        Vec::new()
    }

    /// Back, to the place that was left; from the first place, the overview.
    pub fn go_back(&mut self, number: u64) -> Vec<Step> {
        match self.back.pop() {
            Some(back) => {
                let restore = Restore {
                    selected: back.selected,
                    scroll: back.scroll,
                };
                self.read(number, back.folder, Some(restore))
            }
            None => {
                let mut steps = Vec::new();
                if let Some(running) = self.running() {
                    steps.push(Step::Stop(running));
                }
                steps.push(Step::Leave);
                steps
            }
        }
    }

    /// The name of the selected entry, whether or not the list is there at the moment.
    pub fn selected_name(&self) -> Option<&[u8]> {
        self.cursor.selected()
    }

    /// The selected entry, when the list holds it.
    pub fn selected_entry(&self) -> Option<&Entry> {
        let name = self.cursor.selected()?;
        self.entries().iter().find(|entry| entry.name == name)
    }

    /// Nothing is selected: the item went somewhere else.
    pub fn forget_selection(&mut self) {
        self.set_selected(None);
        self.selected_gone = false;
    }

    /// The folder Open folder shows for the selected item: the item itself when it is a folder that opens in place,
    /// else the folder being browsed. `None` when nothing is selected.
    pub fn open_target(&self) -> Option<Vec<u8>> {
        let name = self.cursor.selected()?;
        let entry = self.entries().iter().find(|entry| entry.name == name)?;
        let mut path = self.folder.as_os_str().as_bytes().to_vec();
        if path != b"/" {
            path.push(b'/');
        }
        path.extend_from_slice(&entry.name);
        let opens_itself = entry.kind == Kind::Folder
            && entry.access == Access::Open
            && matches!(entry.place, Place::Plain);
        Some(folder_to_open(&path, opens_itself))
    }

    /// A part of the path at the top.
    pub fn crumb(&mut self, depth: usize, number: u64) -> Vec<Step> {
        let start = self.start();
        let parts = crumbs(&self.drive_name, &start, &self.folder);
        if depth.saturating_add(1) >= parts.len() {
            return Vec::new();
        }
        let below = self.folder.strip_prefix(&start).unwrap_or(&self.folder);
        let target = below
            .components()
            .take(depth)
            .fold(start.clone(), |path, part| path.join(part));
        if let Some(place) = self.back.iter().rposition(|back| back.folder == target) {
            let back = self.back.drain(place..).next();
            if let Some(back) = back {
                let restore = Restore {
                    selected: back.selected,
                    scroll: back.scroll,
                };
                return self.read(number, back.folder, Some(restore));
            }
        }
        self.back.push(Back {
            folder: self.folder.clone(),
            selected: self.cursor.selected().map(<[u8]>::to_vec),
            scroll: self.cursor.scroll(),
        });
        self.read(number, target, None)
    }

    pub fn press(&mut self, press: BrowsePress, number: u64) -> Vec<Step> {
        match press {
            BrowsePress::Back => self.go_back(number),
            BrowsePress::Stop => match self.running() {
                Some(running) => {
                    // At once: a read that is stuck in one call would never say it stopped.
                    self.open.end = Some(ReadEnd::Stopped);
                    self.open.left = true;
                    vec![Step::Stop(running)]
                }
                _ => Vec::new(),
            },
            BrowsePress::ReadAgain => self.reload(number),
        }
    }

    /// An answer from the reader.
    pub fn event(&mut self, number: u64, event: ReadEvent) -> Outcome {
        if number != self.open.number {
            return Outcome::Nothing;
        }
        if self.open.left {
            return if event == ReadEvent::Ended(ReadEnd::DriveGone) {
                Outcome::DriveGone
            } else {
                Outcome::Nothing
            };
        }
        match event {
            ReadEvent::Listed(listing) => {
                let restore = self.restore.take();
                let (selected, scroll) = match restore {
                    Some(restore) => (restore.selected, restore.scroll),
                    None => (None, 0.0),
                };
                let flagged_gone = listing.pinned_gone;
                self.open.listing = Some(listing);
                self.cursor.rows_changed();
                self.focus += 1;
                // The item that was selected when the folder was left: kept if it is still there, else cleared, and
                // the bar says so.
                let kept = selected
                    .clone()
                    .filter(|name| !flagged_gone && self.entries().iter().any(|e| e.name == *name));
                self.selected_gone = selected.is_some() && kept.is_none();
                self.set_selected(kept);
                // A new place starts at the top; a place come back to starts where it was left.
                self.cursor.restart_at(scroll);
            }
            ReadEvent::Measured(listing) => {
                self.open.listing = Some(listing);
                self.cursor.rows_changed();
                self.apply_gone();
                self.show_selected();
            }
            ReadEvent::Ended(end) => {
                self.open.end = Some(end);
                if end == ReadEnd::DriveGone {
                    return Outcome::DriveGone;
                }
            }
        }
        Outcome::Nothing
    }

    /// A selected item that the reader found gone is cleared, and the bar says so.
    fn apply_gone(&mut self) {
        let gone = self
            .open
            .listing
            .as_ref()
            .is_some_and(|listing| listing.pinned_gone);
        if gone && self.cursor.selected().is_some() {
            self.set_selected(None);
            self.selected_gone = true;
        }
    }

    pub fn view<Tz: TimeZone>(&self, zone: &Tz, scan_time: &str) -> BrowseView {
        let stopped = self.open.end == Some(ReadEnd::Stopped);
        let mut view = BrowseView {
            crumbs: crumbs(&self.drive_name, &self.start(), &self.folder),
            scroll: self.cursor.scroll(),
            scroll_serial: self.cursor.serial(),
            focus_serial: self.focus,
            ..BrowseView::default()
        };
        let back = || (BrowsePress::Back, "Back".to_string());
        let card = |title: &str, body: &[&str], buttons: Vec<(BrowsePress, String)>| BrowseCard {
            busy: false,
            title: title.to_string(),
            body: body.iter().map(ToString::to_string).collect(),
            buttons,
        };
        let Some(listing) = &self.open.listing else {
            view.bar = bar_of(&self.folder, None, false, zone);
            match self.open.end {
                None if self.open.waiting => {
                    view.reading = true;
                    view.card = Some(BrowseCard {
                        busy: true,
                        ..card(
                            "Tidewise is still waiting for this folder.",
                            &[],
                            vec![back()],
                        )
                    });
                }
                None => {
                    view.reading = true;
                    view.card = Some(BrowseCard {
                        busy: true,
                        ..card(
                            "Reading this folder\u{2026}",
                            &[],
                            vec![(BrowsePress::Stop, "Stop".to_string())],
                        )
                    });
                }
                Some(ReadEnd::NotThere) => {
                    view.card = Some(card(
                        "This folder isn't there any more",
                        &["It may have been moved or deleted while you were looking."],
                        vec![back()],
                    ));
                }
                Some(ReadEnd::Stopped) => {
                    view.card = Some(card(
                        "You stopped reading this folder",
                        &["Nothing was changed."],
                        vec![(BrowsePress::ReadAgain, "Read again".to_string()), back()],
                    ));
                }
                Some(_) => {
                    view.card = Some(card(
                        "Tidewise can't read this folder",
                        &[
                            "You may not have permission, or the drive reported an error. Nothing was changed.",
                        ],
                        vec![back()],
                    ));
                }
            }
            return view;
        };
        // While stopped, a folder that was never measured has no size to show.
        let shown: Vec<Entry> = listing
            .chosen
            .entries
            .iter()
            .cloned()
            .map(|mut entry| {
                if stopped && entry.size == Size::Measuring {
                    entry.size = Size::Unknown;
                }
                entry
            })
            .collect();
        view.rows = rows_of(&shown, self.cursor.selected(), zone);
        view.summary = summary(listing);
        view.more = listing
            .chosen
            .more
            .as_ref()
            .map(more_line)
            .unwrap_or_default();
        if listing.from_scan && !scan_time.is_empty() {
            view.scan_note = format!("Folder sizes are from the scan at {scan_time}.");
        }
        let selected = self
            .cursor
            .selected()
            .and_then(|name| shown.iter().find(|entry| entry.name == name));
        view.bar = bar_of(&self.folder, selected, self.selected_gone, zone);
        let read_again = || (BrowsePress::ReadAgain, "Read again".to_string());
        if stopped {
            view.notice = Some(card(
                "",
                &["You stopped reading this folder. Folder sizes aren't shown."],
                vec![read_again()],
            ));
        } else if listing.partial && listing.entries == 0 {
            // An error is never "This folder is empty".
            view.card = Some(card(
                "Tidewise couldn't read everything in this folder",
                &["Nothing was changed."],
                vec![read_again(), back()],
            ));
        } else if listing.partial {
            view.notice = Some(card(
                "",
                &["Tidewise couldn't read everything in this folder."],
                vec![read_again()],
            ));
        } else if listing.entries == 0 {
            view.card = Some(card("This folder is empty.", &[], vec![back()]));
        }
        view
    }
}
