//! Every word of Move to Trash (WBS 9.6, decision 0023): the question, the steps, the results and the reason there is no
//! button. Pure. A `match` on a reason or a result names every variant and has no catch-all, so a new one cannot be
//! forgotten: it does not compile until it has words.
//!
//! Names and paths on screen go through `shown_text::show`. Teal, not red: this can be undone.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::io;

use tidewise_core::trash::ItemKind;
use tidewise_core::trash_move::Unsure;
use tidewise_core::trash_refusal::Why;

/// A title and what is said under it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text {
    pub title: String,
    pub body: String,
}

/// What the check measured, as the dialog says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    pub bytes: u64,
    pub items: u64,
    pub other_names: bool,
}

/// "file", "folder", "link", and "item" for anything else.
pub fn noun(kind: ItemKind) -> &'static str {
    let _ = kind;
    ""
}

/// Why an item has no button, or was not moved. `itself`: the reason is about the item, not about something inside it.
pub fn why_not(why: &Why, itself: bool) -> String {
    let _ = (why, itself);
    String::new()
}

/// What the dialog says: the title, the line of facts (size, entries, the folder it is in), and the body.
pub fn question(
    name: &[u8],
    kind: ItemKind,
    folder: &[u8],
    measured: Measured,
) -> (String, String, String) {
    let _ = (name, kind, folder, measured);
    (String::new(), String::new(), String::new())
}

/// "Checking “x”…".
pub fn checking(name: &[u8]) -> String {
    let _ = name;
    String::new()
}

/// "Moving “x” to the Trash…".
pub fn moving(name: &[u8]) -> String {
    let _ = name;
    String::new()
}

/// The bar when the check has not answered for too long.
pub fn check_stalled() -> String {
    String::new()
}

/// The bar when the move has not answered for too long.
pub fn move_stalled(name: &[u8]) -> String {
    let _ = name;
    String::new()
}

/// A press on a drive whose old thread has not ended.
pub fn still_waiting() -> String {
    String::new()
}

/// The Done bar: "“x” is in the Trash. …".
pub fn done(name: &[u8], kind: ItemKind, other_names: bool) -> String {
    let _ = (name, kind, other_names);
    String::new()
}

/// The item is not what the list showed.
pub fn changed(name: &[u8], kind: ItemKind) -> Text {
    let _ = (name, kind);
    Text::default()
}

/// The system said no.
pub fn failed(kind: ItemKind, why: &Why) -> Text {
    let _ = (kind, why);
    Text::default()
}

/// The drive was gone before anything was tried.
pub fn drive_gone() -> Text {
    Text::default()
}

/// The move ended and it cannot be said where the item is.
pub fn cant_tell(name: &[u8], kind: ItemKind, unsure: &Unsure) -> Text {
    let _ = (name, kind, unsure);
    Text::default()
}

/// The move was refused after the person confirmed.
pub fn refused_after(name: &[u8], why: &Why, itself: bool) -> Text {
    let _ = (name, why, itself);
    Text::default()
}

/// The lines under "Show technical details": the path, the reason's name and the system's error kind.
pub fn technical(path: &[u8], reason: Option<&Why>) -> String {
    let _ = (path, reason);
    String::new()
}

/// What `io::ErrorKind` is for the words of a failure.
pub fn error_kind_of(why: &Why) -> Option<io::ErrorKind> {
    let _ = why;
    None
}

#[cfg(test)]
mod tests;
