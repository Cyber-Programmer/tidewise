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
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::Duration;

use tidewise_core::trash::ItemKind;
use tidewise_core::trash_check::Shown;
use tidewise_core::trash_move::{Outcome, Unsure};
use tidewise_core::trash_refusal::{Refusal, Why};

use crate::storage_model::{Mounting, STALL_AFTER};
use crate::storage_trash_words::{self as words, Measured, Text};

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
    /// Read the open folder again, but only if it is this folder (a task that was left ended late).
    RereadIn(Vec<u8>),
    /// The item is in the Trash: correct what is shown.
    Moved {
        item: Box<Item>,
        measured: Measured,
        trash: PathBuf,
        /// The move was left or given up on: what is shown is corrected, nothing else is touched.
        late: bool,
    },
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
    /// The place of the button in the item's bar. The model sets it; the flow does not know what is selected.
    pub slot: Slot,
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

/// A task that was asked to stop or given up on, whose thread may still run.
#[derive(Debug, Clone)]
struct Left {
    /// The drive it is on.
    mounting: Mounting,
    /// A move keeps its item and what was measured, so that a late "moved" can still correct what is shown.
    moving: Option<(Item, Measured)>,
}

/// The steps of Move to Trash.
#[derive(Debug, Clone)]
pub struct TrashFlow {
    phase: Phase,
    /// Tasks left behind, by number.
    stuck: HashMap<u64, Left>,
    /// The check refused this item: the reason stands where the button was.
    refused: Option<(Selection, String)>,
    /// What the bar says about the last press, and for which item.
    notice: Option<(Selection, String)>,
}

impl Default for TrashFlow {
    fn default() -> Self {
        Self::new()
    }
}

fn card(text: Text, look_again: bool, technical: Option<String>) -> Phase {
    Phase::Card(Box::new(ResultCard {
        title: text.title,
        body: text.body,
        look_again,
        technical,
        technical_open: false,
    }))
}

impl TrashFlow {
    pub fn new() -> Self {
        Self {
            phase: Phase::Idle,
            stuck: HashMap::new(),
            refused: None,
            notice: None,
        }
    }

    /// A thread has ended: it is no longer waited for.
    fn thread_ended(&mut self, number: u64) -> Option<Left> {
        let left = self.stuck.remove(&number);
        if left.is_some() {
            self.notice = None;
        }
        left
    }

    /// A card for a result, with Look again only where a folder is open to look at again: on Largest files there is none.
    fn result(item: &Item, text: Text, look_again: bool, technical: Option<String>) -> Phase {
        card(
            text,
            look_again && item.id.scene != Scene::Largest,
            technical,
        )
    }

    /// The bar's Move to Trash was pressed for `item`, as task `number`.
    pub fn press(&mut self, item: Item, number: u64, now: Duration) -> Vec<Act> {
        if self.phase != Phase::Idle {
            return Vec::new();
        }
        if self.drive_waited_for(&item.id.mounting) {
            self.notice = Some((item.id.clone(), words::still_waiting()));
            return Vec::new();
        }
        self.notice = None;
        self.phase = Phase::Checking {
            number,
            item: item.clone(),
            since: now,
            beat: Beat {
                count: 0,
                at: now,
                stalled: false,
            },
            visible: false,
        };
        vec![Act::Check {
            number,
            item: Box::new(item),
        }]
    }

    /// The check `number` ended. `selected`: the item is still the one selected.
    pub fn checked(
        &mut self,
        number: u64,
        answer: CheckAnswer,
        selected: bool,
        now: Duration,
    ) -> Vec<Act> {
        self.thread_ended(number);
        let item = match &self.phase {
            Phase::Checking {
                number: own, item, ..
            } if *own == number => item.clone(),
            // Late: cancelled, given up on or left. What it passed is let go of.
            _ => return Self::drop_if_ready(&answer, number),
        };
        self.phase = Phase::Idle;
        if !selected {
            return Self::drop_if_ready(&answer, number);
        }
        match answer {
            CheckAnswer::Ready(measured) => {
                self.phase = Phase::Ready {
                    number,
                    item,
                    measured,
                    opened_at: now,
                };
            }
            CheckAnswer::Refused(refusal) => {
                let itself = refusal.path.as_os_str().as_bytes() == item.id.path.as_slice();
                self.refused = Some((item.id, words::why_not(&refusal.why, itself)));
            }
            CheckAnswer::Changed => {
                self.phase = Self::result(&item, words::changed(&item.name, item.kind), true, None);
            }
            CheckAnswer::Stopped => {}
            CheckAnswer::DriveGone => self.phase = card(words::drive_gone(), false, None),
            CheckAnswer::Lost => {
                self.refused = Some((item.id, words::why_not(&Why::BadPath, true)));
            }
        }
        Vec::new()
    }

    fn drop_if_ready(answer: &CheckAnswer, check: u64) -> Vec<Act> {
        if matches!(answer, CheckAnswer::Ready(_)) {
            vec![Act::Drop { check }]
        } else {
            Vec::new()
        }
    }

    /// The question's Move to Trash, as task `number`.
    pub fn confirm(&mut self, number: u64, now: Duration) -> Vec<Act> {
        let Phase::Ready {
            number: check,
            item,
            measured,
            opened_at,
        } = &self.phase
        else {
            return Vec::new();
        };
        if now.saturating_sub(*opened_at) < CONFIRM_AFTER {
            return Vec::new();
        }
        let check = *check;
        self.phase = Phase::Moving {
            number,
            item: item.clone(),
            measured: *measured,
            since: now,
            beat: Beat {
                count: 0,
                at: now,
                stalled: false,
            },
            visible: false,
            stopping: false,
        };
        vec![Act::Move { number, check }]
    }

    /// Cancel on the question or in the bar while checking, and Escape.
    pub fn cancel(&mut self) -> Vec<Act> {
        match &self.phase {
            Phase::Checking { number, item, .. } => {
                let (number, mounting) = (*number, item.id.mounting.clone());
                self.phase = Phase::Idle;
                self.stuck.insert(
                    number,
                    Left {
                        mounting,
                        moving: None,
                    },
                );
                vec![Act::Stop { number }]
            }
            Phase::Ready { number, .. } => {
                let check = *number;
                self.phase = Phase::Idle;
                vec![Act::Drop { check }]
            }
            Phase::Card(_) => self.close(),
            Phase::Idle | Phase::Moving { .. } | Phase::Done { .. } => Vec::new(),
        }
    }

    /// Stop while moving, Stop waiting while a check does not answer.
    pub fn stop(&mut self) -> Vec<Act> {
        match &mut self.phase {
            Phase::Checking { .. } => self.cancel(),
            Phase::Moving {
                number,
                beat,
                stopping,
                ..
            } => {
                if beat.stalled {
                    return self.close();
                }
                *stopping = true;
                vec![Act::Stop { number: *number }]
            }
            Phase::Idle | Phase::Ready { .. } | Phase::Card(_) | Phase::Done { .. } => Vec::new(),
        }
    }

    /// Close on a card, or on the bar of a move that does not answer.
    pub fn close(&mut self) -> Vec<Act> {
        match &self.phase {
            Phase::Moving {
                number,
                item,
                measured,
                beat,
                ..
            } if beat.stalled => {
                let number = *number;
                let left = Left {
                    mounting: item.id.mounting.clone(),
                    moving: Some((item.clone(), *measured)),
                };
                self.phase = Phase::Idle;
                self.stuck.insert(number, left);
                // The words stay (nobody can tell yet), but the move is asked to stop.
                return vec![Act::Stop { number }];
            }
            Phase::Card(_) | Phase::Done { .. } => self.phase = Phase::Idle,
            Phase::Idle | Phase::Checking { .. } | Phase::Ready { .. } | Phase::Moving { .. } => {}
        }
        Vec::new()
    }

    /// Look again on a card: closes it and reads the folder again.
    pub fn look_again(&mut self) -> Vec<Act> {
        match &self.phase {
            Phase::Card(found) if found.look_again => {
                self.phase = Phase::Idle;
                vec![Act::Reread]
            }
            _ => Vec::new(),
        }
    }

    pub fn toggle_technical(&mut self) {
        if let Phase::Card(found) = &mut self.phase
            && found.technical.is_some()
        {
            found.technical_open = !found.technical_open;
        }
    }

    /// The move `number` ended; `None` when its thread ended with no answer.
    pub fn moved(&mut self, number: u64, answer: Option<Outcome>, _now: Duration) -> Vec<Act> {
        let left = self.thread_ended(number);
        let (item, measured) = match &self.phase {
            Phase::Moving {
                number: own,
                item,
                measured,
                ..
            } if *own == number => (item.clone(), *measured),
            // Late: given up on or left. Nothing is shown and nothing selected is touched. If it moved after all, what is
            // shown is corrected; otherwise only the folder it was in may have changed.
            _ => {
                return match (left.and_then(|left| left.moving), answer) {
                    (Some((item, measured)), Some(Outcome::Moved { trash, .. })) => {
                        vec![Act::Moved {
                            item: Box::new(item),
                            measured,
                            trash,
                            late: true,
                        }]
                    }
                    (Some((item, _)), _) => vec![Act::RereadIn(item.folder)],
                    (None, _) => vec![Act::Reread],
                };
            }
        };
        self.phase = Phase::Idle;
        let path = item.id.path.clone();
        match answer {
            Some(Outcome::Moved { trash, .. }) => {
                self.phase = Phase::Done {
                    item: item.clone(),
                    measured,
                };
                return vec![Act::Moved {
                    item: Box::new(item),
                    measured,
                    trash,
                    late: false,
                }];
            }
            Some(Outcome::Stopped) => {}
            Some(Outcome::DriveGone) => self.phase = card(words::drive_gone(), false, None),
            Some(Outcome::Changed) => {
                self.phase = Self::result(&item, words::changed(&item.name, item.kind), true, None);
            }
            Some(Outcome::Refused(refusal)) => {
                let itself = refusal.path.as_os_str().as_bytes() == path.as_slice();
                let text = words::refused_after(&item.name, &refusal.why, itself);
                let details = words::technical(&path, Some(&refusal.why));
                self.phase = card(text, false, Some(details));
            }
            Some(Outcome::Failed(why)) => {
                let details = words::technical(&path, Some(&why));
                self.phase = card(words::failed(item.kind, &why), false, Some(details));
            }
            Some(Outcome::CantTell(unsure)) => {
                let look = !matches!(unsure, Unsure::DriveGone);
                let text = words::cant_tell(&item.name, item.kind, &unsure);
                self.phase = Self::result(&item, text, look, None);
            }
            None => {
                let text = words::cant_tell(&item.name, item.kind, &Unsure::NoAnswer);
                self.phase = Self::result(&item, text, true, None);
            }
        }
        Vec::new()
    }

    /// The close dialog opened: an open question closes. A running move and a card stay as they are.
    pub fn cancel_question(&mut self) -> Vec<Act> {
        match &self.phase {
            Phase::Ready { number, .. } => {
                let check = *number;
                self.phase = Phase::Idle;
                vec![Act::Drop { check }]
            }
            _ => Vec::new(),
        }
    }

    /// The question's card was made anew (it is on screen now): its 400 ms start again.
    pub fn rearm(&mut self, now: Duration) {
        if let Phase::Ready { opened_at, .. } = &mut self.phase {
            *opened_at = now;
        }
    }

    /// The thread of the move `number` never started: nothing was tried.
    pub fn not_started(&mut self, number: u64) -> Vec<Act> {
        if let Phase::Moving {
            number: own, item, ..
        } = &self.phase
            && *own == number
        {
            self.phase = card(words::not_started(&item.name), false, None);
        }
        Vec::new()
    }

    /// The number of the check or move that this step is waiting for, if any.
    pub fn running(&self) -> Option<u64> {
        match &self.phase {
            Phase::Checking { number, .. } | Phase::Moving { number, .. } => Some(*number),
            _ => None,
        }
    }

    /// The glue read the heartbeat of task `number`.
    pub fn beat(&mut self, number: u64, count: u64, now: Duration) {
        let found = match &mut self.phase {
            Phase::Checking {
                number: own, beat, ..
            }
            | Phase::Moving {
                number: own, beat, ..
            } if *own == number => beat,
            _ => return,
        };
        if count != found.count {
            *found = Beat {
                count,
                at: now,
                stalled: false,
            };
        } else if now.saturating_sub(found.at) >= STALL_AFTER {
            found.stalled = true;
        }
    }

    /// Time passed.
    pub fn tick(&mut self, now: Duration) {
        match &mut self.phase {
            Phase::Checking { since, visible, .. } | Phase::Moving { since, visible, .. } => {
                if now.saturating_sub(*since) >= SHOW_AFTER {
                    *visible = true;
                }
            }
            Phase::Idle | Phase::Ready { .. } | Phase::Card(_) | Phase::Done { .. } => {}
        }
    }

    /// The thread of task `number` has ended.
    pub fn ended(&mut self, number: u64) {
        self.thread_ended(number);
    }

    /// What is selected now, and where: a check for something else is stopped, a question for something else closes, a
    /// refusal or a Done bar that was about something else goes.
    pub fn settle(&mut self, selected: Option<&Selection>, scene: Option<&Scene>) -> Vec<Act> {
        if self
            .refused
            .as_ref()
            .is_some_and(|(id, _)| Some(id) != selected)
        {
            self.refused = None;
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(id, _)| Some(id) != selected)
        {
            self.notice = None;
        }
        match &self.phase {
            Phase::Checking { item, .. } if selected != Some(&item.id) => self.cancel(),
            Phase::Ready { item, .. } if selected != Some(&item.id) => self.cancel(),
            Phase::Done { item, .. } if selected.is_some() || scene != Some(&item.id.scene) => {
                self.phase = Phase::Idle;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The open folder was read again: a refusal of an item in it is looked at anew.
    pub fn folder_read(&mut self) {
        self.refused = None;
    }

    /// Storage was left, or the window is closing.
    pub fn leave(&mut self) -> Vec<Act> {
        match &self.phase {
            Phase::Checking { .. } | Phase::Ready { .. } => self.cancel(),
            Phase::Moving {
                number,
                item,
                measured,
                ..
            } => {
                let number = *number;
                let left = Left {
                    mounting: item.id.mounting.clone(),
                    moving: Some((item.clone(), *measured)),
                };
                self.phase = Phase::Idle;
                self.stuck.insert(number, left);
                vec![Act::Stop { number }]
            }
            Phase::Card(_) => {
                self.phase = Phase::Idle;
                Vec::new()
            }
            Phase::Idle | Phase::Done { .. } => Vec::new(),
        }
    }

    /// The reason the check gave for this item, if it did.
    pub fn refusal_for(&self, id: &Selection) -> Option<&str> {
        self.refused
            .as_ref()
            .filter(|(own, _)| own == id)
            .map(|(_, words)| words.as_str())
    }

    /// A step runs, or a question or a card is open.
    pub fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle | Phase::Done { .. })
    }

    /// Whether a press on a drive is waiting for an old thread.
    pub fn drive_waited_for(&self, mounting: &Mounting) -> bool {
        self.stuck.values().any(|held| held.mounting == *mounting)
    }

    /// The selection of the check `number`, while it is the step that runs.
    pub fn checking_id(&self, number: u64) -> Option<&Selection> {
        match &self.phase {
            Phase::Checking {
                number: own, item, ..
            } if *own == number => Some(&item.id),
            _ => None,
        }
    }

    pub fn view(&self) -> TrashView {
        let busy = |text: String, button: (TrashPress, &str)| BarMode::Busy {
            text,
            button: (button.0, button.1.to_string()),
        };
        let bar = match &self.phase {
            Phase::Checking { beat, .. } if beat.stalled => {
                busy(words::check_stalled(), (TrashPress::Stop, "Stop waiting"))
            }
            Phase::Checking {
                item,
                visible: true,
                ..
            } => busy(words::checking(&item.name), (TrashPress::Cancel, "Cancel")),
            Phase::Moving { item, beat, .. } if beat.stalled => busy(
                words::move_stalled(&item.name),
                (TrashPress::Close, "Close"),
            ),
            Phase::Moving {
                item,
                visible: true,
                ..
            } => busy(words::moving(&item.name), (TrashPress::Stop, "Stop")),
            Phase::Done { item, measured } => BarMode::Done {
                text: words::done(&item.name, item.kind, measured.other_names),
                button: (TrashPress::OpenCleanUp, "Open Clean up".to_string()),
            },
            _ => BarMode::Item,
        };
        let card = match &self.phase {
            Phase::Ready { item, measured, .. } => {
                let (title, facts, body) =
                    words::question(&item.name, item.kind, &item.folder, *measured);
                Some(CardView {
                    title,
                    facts,
                    body,
                    buttons: vec![
                        (TrashPress::Cancel, "Cancel".to_string()),
                        (TrashPress::Confirm, "Move to Trash".to_string()),
                    ],
                    ..CardView::default()
                })
            }
            Phase::Card(found) => {
                let look = if found.look_again {
                    (TrashPress::LookAgain, "Look again")
                } else {
                    (TrashPress::Close, "Close")
                };
                Some(CardView {
                    title: found.title.clone(),
                    facts: String::new(),
                    body: found.body.clone(),
                    buttons: vec![(look.0, look.1.to_string())],
                    technical_link: match (&found.technical, found.technical_open) {
                        (None, _) => String::new(),
                        (Some(_), false) => "Show technical details".to_string(),
                        (Some(_), true) => "Hide technical details".to_string(),
                    },
                    technical: match (&found.technical, found.technical_open) {
                        (Some(lines), true) => lines.lines().map(str::to_string).collect(),
                        _ => Vec::new(),
                    },
                })
            }
            _ => None,
        };
        TrashView {
            slot: Slot::Hidden,
            bar,
            card,
            notice: self
                .notice
                .as_ref()
                .map(|(_, text)| text.clone())
                .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests;
