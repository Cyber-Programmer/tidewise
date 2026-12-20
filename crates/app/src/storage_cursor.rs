//! The part of a list that browsing and Largest files share (WBS 9.5): which row is selected (by a key made of bytes,
//! never by position, so it survives a list that changes), where the list is scrolled, what a click and a key do.
//! No Slint types, no threads, no clock.
//!
//! - **A click selects and never moves the list.** Keys move it only as far as the selected row needs.
//! - **A second click opens only what the first selected.** When the rows changed between two clicks, the second click
//!   only selects (`double_is_safe`).
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use crate::list_scroll::{moved_selection, rows_per_page, scroll_to_show};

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

/// The selection and the scroll of one list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cursor {
    selected: Option<Vec<u8>>,
    /// Pixels the list is scrolled down.
    scroll: f32,
    /// Changes whenever the screen must be told to scroll.
    serial: u64,
    visible: f32,
    /// The rows changed since the last click.
    rows_changed: bool,
    /// The rows had changed since the click before the latest one.
    last_click_stale: bool,
}

impl Cursor {
    pub fn new() -> Self {
        Self {
            serial: 1,
            ..Self::default()
        }
    }

    pub fn selected(&self) -> Option<&[u8]> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, key: Option<Vec<u8>>) {
        self.selected = key;
    }

    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn visible(&self) -> f32 {
        self.visible
    }

    /// The person scrolled: the position is remembered, and the screen is not told to scroll.
    pub fn scrolled(&mut self, offset: f32) {
        self.scroll = offset.max(0.0);
    }

    pub fn resized(&mut self, visible: f32) {
        self.visible = visible.max(0.0);
    }

    /// The list must show this offset: the screen is told to scroll when it differs.
    pub fn move_list(&mut self, offset: f32) {
        if (offset - self.scroll).abs() > f32::EPSILON {
            self.scroll = offset;
            self.serial += 1;
        }
    }

    /// A new list starts at `offset` and the screen is told, whether or not that differs.
    pub fn restart_at(&mut self, offset: f32) {
        self.scroll = offset;
        self.serial += 1;
    }

    /// The rows are not the ones the last click saw.
    pub fn rows_changed(&mut self) {
        self.rows_changed = true;
    }

    pub fn index_of_selected(&self, keys: &[&[u8]]) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        keys.iter().position(|key| *key == selected)
    }

    /// Keeps the selected row in view, moving the list only as far as it needs. `above` is how far down the scrolled
    /// area the first row starts (0 when the list is the whole area).
    pub fn show_selected(&mut self, keys: &[&[u8]], row_height: f32, above: f32) {
        if let Some(index) = self.index_of_selected(keys) {
            let wanted =
                scroll_to_show(index, row_height, self.visible, self.scroll - above) + above;
            self.move_list(wanted.max(0.0));
        }
    }

    /// A click on row `index`: selects it (and never moves the list). Returns the key now selected.
    pub fn click(&mut self, index: usize, keys: &[&[u8]]) -> Option<Vec<u8>> {
        self.last_click_stale = self.rows_changed;
        self.rows_changed = false;
        let key = keys.get(index).map(|key| key.to_vec())?;
        self.selected = Some(key.clone());
        Some(key)
    }

    /// A double-click on row `index` may open it: the rows did not change since the first click, and the row is the
    /// one that was selected.
    pub fn double_is_safe(&self, index: usize, keys: &[&[u8]]) -> bool {
        !self.last_click_stale
            && keys
                .get(index)
                .is_some_and(|key| self.selected.as_deref() == Some(*key))
    }

    /// A movement key (not `Open` or `Back`): selects the row it lands on and keeps it in view. Returns the key now
    /// selected, `None` when the key is no movement or there are no rows.
    pub fn step(
        &mut self,
        key: BrowseKey,
        keys: &[&[u8]],
        row_height: f32,
        above: f32,
    ) -> Option<Vec<u8>> {
        let count = keys.len();
        let page = isize::try_from(rows_per_page(self.visible, row_height)).unwrap_or(1);
        let current = self.index_of_selected(keys);
        let target = match key {
            BrowseKey::Open | BrowseKey::Back => return None,
            BrowseKey::Home => count.checked_sub(1).map(|_| 0),
            BrowseKey::End => count.checked_sub(1),
            // With nothing selected, any movement selects the first row.
            _ if current.is_none() => count.checked_sub(1).map(|_| 0),
            BrowseKey::Up => moved_selection(current, count, -1),
            BrowseKey::Down => moved_selection(current, count, 1),
            BrowseKey::PageUp => moved_selection(current, count, -page),
            BrowseKey::PageDown => moved_selection(current, count, page),
        };
        let chosen = target
            .and_then(|index| keys.get(index))
            .map(|key| key.to_vec())?;
        self.selected = Some(chosen.clone());
        self.show_selected(keys, row_height, above);
        Some(chosen)
    }
}
