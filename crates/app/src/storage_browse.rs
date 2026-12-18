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
use std::path::PathBuf;
use std::sync::Arc;

use tidewise_core::drives::{Drive, DriveKey, LeftOut};
use tidewise_core::folder_known::KnownSize;
use tidewise_core::folder_read::Pin;
use tidewise_core::scan_plan::{SameFiles, Skip};

use crate::storage_browse_view::{Bar, Crumb, Row};

/// The height of one row of the list, in pixels (`Theme.browse-row-height`; a layout test keeps them equal).
pub const ROW_HEIGHT: f32 = 52.0;

/// A key the list answers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Enter: opens the selected folder. A file does nothing.
    Open,
    /// Backspace or Alt+Left.
    Back,
}

/// A button of the browsing screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowsePress {
    Back,
    Stop,
    ReadAgain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseCard {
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
}
