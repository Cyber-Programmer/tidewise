//! The steps of Move to Trash on the Storage screen (WBS 9.6 stage B, decision 0023): what is pressed, what is shown and
//! what is asked of the glue. One step at a time, never two. No Slint types, no clock (the glue passes the time since
//! something fixed), no threads, no disk.
//!
//! ```text
//! Idle -press-> Checking -> Ready (the question) -confirm-> Moving -> Done or a card
//!                 |  |_ a refusal: the reason takes the button's place
//!                 |_ Cancel, a changed selection, leaving Storage: Idle, and the check is asked to stop
//! ```
//!
//! - **The item is the one selected when the button was pressed** (`Item`), whatever the list does later.
//! - **Checking and Moving show only after 200 ms** (`SHOW_AFTER`); a press before that starts nothing.
//! - **The question's button ignores a press in the first 400 ms** (`CONFIRM_AFTER`): a double press, or a held Enter,
//!   cannot confirm what was not yet read. Only `Ready`, with the number of its own check, can be confirmed: a late
//!   answer, a cancelled check or a card never can.
//! - **No dialog opens for an item that is no longer selected** (`checked` is told, and `settle` cancels a check as
//!   soon as the selection changes).
//! - **No heartbeat for `STALL_AFTER`**: the step says the drive isn't answering and can be left. The thread may live on:
//!   while it does, a press on that drive starts nothing ("still waiting"), and a late result is dropped (the folder is
//!   read again when a move's comes).
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use tidewise_core::trash::ItemKind;
use tidewise_core::trash_check::Shown;
use tidewise_core::trash_move::Outcome;
use tidewise_core::trash_refusal::Refusal;

use crate::storage_model::{Mounting, STALL_AFTER};
use crate::storage_trash_words::Measured;

/// A step shows after this long, and not before.
pub const SHOW_AFTER: Duration = Duration::from_millis(200);
/// The question's Move to Trash ignores a press before this long has passed since it appeared.
pub const CONFIRM_AFTER: Duration = Duration::from_millis(400);

/// Where the item was selected: a folder that is open, or the Largest files page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scene {
    Folder(PathBuf),
    Largest,
}

/// Which item is selected, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub mounting: Mounting,
    pub scene: Scene,
    /// The whole path, as bytes (never the text on screen).
    pub path: Vec<u8>,
}

/// The item that was selected when the button was pressed, with what the list showed of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: Selection,
    pub name: Vec<u8>,
    /// The folder it is in, as bytes.
    pub folder: Vec<u8>,
    pub kind: ItemKind,
    /// Last changed, seconds since 1970.
    pub changed: i64,
    /// The space on disk of a file.
    pub bytes: Option<u64>,
}

impl Item {
    /// What the list showed, for the check to compare with.
    pub fn shown(&self) -> Shown {
        Shown {
            kind: self.kind,
            changed: self.changed,
            bytes: self.bytes,
        }
    }
}

/// What the check came to, as the glue tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckAnswer {
    Ready(Measured),
    Refused(Refusal),
    Changed,
    Stopped,
    DriveGone,
    /// The thread ended without an answer.
    Lost,
}

/// The buttons of the bar and the cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashPress {
    /// The bar's Move to Trash.
    Start,
    /// The question's Move to Trash.
    Confirm,
    Cancel,
    /// Stop (moving) and Stop waiting (checking, not answering).
    Stop,
    Close,
    LookAgain,
    Technical,
    OpenCleanUp,
}

/// What the flow asks of the model and the glue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Start the check of this item as task `number`.
    Check { number: u64, item: Box<Item> },
    /// Start the move of what check `check` passed, as task `number`.
    Move { number: u64, check: u64 },
    /// Ask task `number` to stop.
    Stop { number: u64 },
    /// Let go of what check `check` passed.
    Drop { check: u64 },
    /// Read the open folder again.
    Reread,
    /// The item is in the Trash: correct what is shown.
    Moved {
        item: Box<Item>,
        measured: Measured,
        trash: PathBuf,
    },
    OpenCleanUp,
}

/// The place the button had in the actions bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Slot {
    /// Nothing is selected.
    #[default]
    Hidden,
    Button,
    /// Why there is no button: never a greyed one.
    Reason(String),
}

/// The actions bar while a step runs or after a move.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BarMode {
    /// The usual bar: the item and its buttons.
    #[default]
    Item,
    Busy {
        text: String,
        button: (TrashPress, String),
    },
    Done {
        text: String,
        button: (TrashPress, String),
    },
}

/// The one card of the overlay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardView {
    pub title: String,
    /// Size, entries and folder: only the question has it.
    pub facts: String,
    pub body: String,
    /// The first button has the keyboard focus.
    pub buttons: Vec<(TrashPress, String)>,
    pub technical_link: String,
    pub technical: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrashView {
    pub bar: BarMode,
    pub card: Option<CardView>,
    /// What the bar says about the last press (the drive is still waited for).
    pub notice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Beat {
    count: u64,
    at: Duration,
    stalled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Idle,
    Checking {
        number: u64,
        item: Item,
        since: Duration,
        beat: Beat,
        visible: bool,
    },
    Ready {
        number: u64,
        item: Item,
        measured: Measured,
        opened_at: Duration,
    },
    Moving {
        number: u64,
        item: Item,
        measured: Measured,
        since: Duration,
        beat: Beat,
        visible: bool,
        stopping: bool,
    },
    Card(Box<ResultCard>),
    Done {
        item: Item,
        measured: Measured,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResultCard {
    title: String,
    body: String,
    /// Look again closes the card and reads the folder again.
    look_again: bool,
    technical: Option<String>,
    technical_open: bool,
}

/// The steps of Move to Trash.
#[derive(Debug, Clone)]
pub struct TrashFlow {
    phase: Phase,
    /// Tasks asked to stop or given up on whose thread may still run, with the drive each is on.
    stuck: HashMap<u64, Mounting>,
    /// The check refused this item: the reason stands where the button was.
    refused: Option<(Selection, String)>,
    notice: String,
}

impl Default for TrashFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl TrashFlow {
    pub fn new() -> Self {
        Self {
            phase: Phase::Idle,
            stuck: HashMap::new(),
            refused: None,
            notice: String::new(),
        }
    }

    /// The bar's Move to Trash was pressed for `item`, as task `number`.
    pub fn press(&mut self, item: Item, number: u64, now: Duration) -> Vec<Act> {
        let _ = (item, number, now);
        Vec::new()
    }

    /// The check `number` ended. `selected`: the item is still the one selected.
    pub fn checked(
        &mut self,
        number: u64,
        answer: CheckAnswer,
        selected: bool,
        now: Duration,
    ) -> Vec<Act> {
        let _ = (number, answer, selected, now);
        Vec::new()
    }

    /// The question's Move to Trash, as task `number`.
    pub fn confirm(&mut self, number: u64, now: Duration) -> Vec<Act> {
        let _ = (number, now);
        Vec::new()
    }

    /// Cancel on the question or in the bar while checking, and Escape.
    pub fn cancel(&mut self) -> Vec<Act> {
        Vec::new()
    }

    /// Stop while moving, Stop waiting while a step does not answer.
    pub fn stop(&mut self) -> Vec<Act> {
        Vec::new()
    }

    /// Close on a card, or on the bar of a move that does not answer.
    pub fn close(&mut self) -> Vec<Act> {
        Vec::new()
    }

    /// Look again on a card: closes it and reads the folder again.
    pub fn look_again(&mut self) -> Vec<Act> {
        Vec::new()
    }

    pub fn toggle_technical(&mut self) {}

    /// The move `number` ended; `None` when its thread ended with no answer.
    pub fn moved(&mut self, number: u64, answer: Option<Outcome>, now: Duration) -> Vec<Act> {
        let _ = (number, answer, now);
        Vec::new()
    }

    /// The glue read the heartbeat of task `number`.
    pub fn beat(&mut self, number: u64, count: u64, now: Duration) {
        let _ = (number, count, now);
    }

    /// Time passed.
    pub fn tick(&mut self, now: Duration) {
        let _ = now;
    }

    /// The thread of task `number` has ended.
    pub fn ended(&mut self, number: u64) {
        let _ = number;
    }

    /// What is selected now: a check for something else is stopped, a question for something else closes, a refusal or
    /// a Done bar that was about something else goes.
    pub fn settle(&mut self, selected: Option<&Selection>, scene: Option<&Scene>) -> Vec<Act> {
        let _ = (selected, scene);
        Vec::new()
    }

    /// The open folder was read again: a refusal of an item in it is looked at anew.
    pub fn folder_read(&mut self) {}

    /// Storage was left, or the window is closing.
    pub fn leave(&mut self) -> Vec<Act> {
        Vec::new()
    }

    /// The reason the check gave for this item, if it did.
    pub fn refusal_for(&self, id: &Selection) -> Option<&str> {
        let _ = id;
        None
    }

    /// A step runs, or its question is open: the item bar's other buttons do nothing in the meantime.
    pub fn busy(&self) -> bool {
        false
    }

    /// Whether a press on a drive is waiting for an old thread.
    pub fn drive_waited_for(&self, mounting: &Mounting) -> bool {
        let _ = mounting;
        false
    }

    pub fn view(&self) -> TrashView {
        TrashView::default()
    }
}

#[cfg(test)]
mod tests;
