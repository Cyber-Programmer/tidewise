//! Move to Trash in the Storage model (WBS 9.6 stage B): which item is selected, the button or the reason that stands in
//! its place, and what the answers of the check and of the move do to the screen.

use std::time::Duration;

use tidewise_core::trash_move::Outcome as Moved;

use super::*;
use crate::storage_trash::{CheckAnswer, TrashPress};

/// What is known of the main folders: read once, on a worker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) enum MainFolders {
    #[default]
    Unasked,
    Reading(u64),
    Known(Vec<PathBuf>),
    /// `user-dirs.dirs` could not be read: the button shows, and the full check refuses.
    Unreadable,
}

impl StorageModel {
    /// The session's folders and the person's id, read where the screen is (no disk is touched to read them).
    pub fn with_session(mut self, session: Surroundings) -> Self {
        self.session = session;
        self
    }

    pub(super) fn trash_wants_main_folders(&mut self) -> Option<Work> {
        None
    }

    /// What reading `user-dirs.dirs` gave: `Ok(None)` is a missing file.
    pub fn main_folders_read(&mut self, number: u64, text: Result<Option<Vec<u8>>, ()>) {
        let _ = (number, text);
    }

    pub(super) fn trash_view(&self) -> TrashView {
        TrashView::default()
    }

    /// A button of Move to Trash, at `now` (the time since something fixed).
    pub fn trash_press(&mut self, press: TrashPress, now: Duration) -> Vec<Work> {
        let _ = (press, now);
        Vec::new()
    }

    /// The check `number` ended.
    pub fn trash_checked(&mut self, number: u64, answer: CheckAnswer, now: Duration) -> Vec<Work> {
        let _ = (number, answer, now);
        Vec::new()
    }

    /// The move `number` ended; `None` when its thread ended with no answer.
    pub fn trash_moved(&mut self, number: u64, answer: Option<Moved>, now: Duration) -> Vec<Work> {
        let _ = (number, answer, now);
        Vec::new()
    }

    pub fn trash_beat(&mut self, number: u64, count: u64, now: Duration) {
        let _ = (number, count, now);
    }

    pub fn trash_tick(&mut self, now: Duration) {
        let _ = now;
    }

    /// Looks at what is selected: a check for something else is stopped, a question for something else closes.
    pub fn trash_settle(&mut self) -> Vec<Work> {
        Vec::new()
    }

    /// Storage was left, or the window is closing.
    pub fn trash_leave(&mut self) -> Vec<Work> {
        Vec::new()
    }
}
