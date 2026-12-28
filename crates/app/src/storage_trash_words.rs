//! Every word of Move to Trash (WBS 9.6, decision 0023): the question, the steps, the results and the reason there is no
//! button. Pure. A `match` on a reason or a result names every variant and has no catch-all, so a new one cannot be
//! forgotten: it does not compile until it has words.
//!
//! Names and paths on screen go through `shown_text::show`. Teal, not red: this can be undone.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::io;

use tidewise_core::shown_text::show;
use tidewise_core::trash::ItemKind;
use tidewise_core::trash_move::Unsure;
use tidewise_core::trash_refusal::Why;

use crate::clean_view::count;
use crate::storage_size::storage_size;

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

/// The name between curly quotes, made safe to show.
fn quoted(name: &[u8]) -> String {
    format!("\u{201c}{}\u{201d}", show(name).text)
}

/// "file", "folder", "link", and "item" for anything else.
pub fn noun(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::File => "file",
        ItemKind::Folder => "folder",
        ItemKind::Link => "link",
        ItemKind::Other => "item",
    }
}

/// Why an item has no button, or was not moved. `itself`: the reason is about the item, not about something inside it.
pub fn why_not(why: &Why, itself: bool) -> String {
    let words = match why {
        Why::BadPath | Why::Failed(_) => "Tidewise couldn't check this, so it leaves it alone.",
        Why::OutsideHome | Why::Root | Why::HoldsHome => {
            "This is outside your home folder, so Tidewise doesn't move it. To remove an app, use Apps."
        }
        Why::Hidden => {
            "Hidden files and folders hold your apps' settings and data, so Tidewise doesn't move them."
        }
        Why::MainFolder => {
            "Your desktop expects this folder to be here. You can move what is inside it."
        }
        Why::HoldsMainFolder => {
            "One of your main folders, such as Documents, is inside. Your desktop expects it to be here."
        }
        Why::Home => "This is your home folder. You can move what is inside it.",
        Why::MountPoint => "A drive is connected here.",
        Why::HoldsMount => "Another drive is connected inside this folder.",
        Why::Trash => {
            "The Trash is here, so this stays where it is. To empty the Trash, use Clean up."
        }
        Why::NotALocalDrive => "Tidewise can't use the Trash on this kind of drive.",
        Why::WindowsSystem => "Windows keeps this for itself, so Tidewise doesn't move it.",
        Why::WindowsDrive => {
            "Windows is installed on this drive, so Tidewise doesn't move anything on it."
        }
        Why::UnknownMainFolders => {
            "Tidewise couldn't tell which folders are your main ones, so it doesn't move anything."
        }
        Why::NotYours if itself => "This belongs to another user.",
        Why::NotYours => {
            "Some files inside belong to another user, so the Trash couldn't be emptied afterwards."
        }
        Why::OthersCanWrite => {
            "Other users can change files inside, so the Trash couldn't be emptied safely afterwards."
        }
        Why::Unreadable => "Tidewise couldn't look at all of this, so it leaves it alone.",
        Why::TooDeep => {
            "The folders inside go too deep, so the Trash couldn't be emptied afterwards."
        }
        Why::OwnerCannotWrite if itself => {
            "This folder is read-only, so the Trash couldn't be emptied afterwards."
        }
        Why::OwnerCannotWrite => {
            "Some folders inside are read-only, so the Trash couldn't be emptied afterwards."
        }
        Why::ParentNotWritable => {
            "The folder this is in can't be changed, so nothing can be moved out of it."
        }
        Why::OtherDevice => {
            "Part of this is stored separately on the drive, so the Trash couldn't be emptied afterwards."
        }
        Why::TrashOnOtherDevice => {
            "This is stored in a separate part of the drive, which the Trash can't reach."
        }
        Why::ReadOnly => "This drive can only be read, not changed.",
        Why::NoTrash => {
            "This drive doesn't let you make a Trash on it, so nothing can be moved there safely."
        }
        Why::BadTrash(_) => {
            "The Trash on this drive isn't safe to use, so nothing can be moved there."
        }
    };
    words.to_string()
}

/// What the dialog says: the title, the line of facts (size, entries, the folder it is in), and the body.
pub fn question(
    name: &[u8],
    kind: ItemKind,
    folder: &[u8],
    measured: Measured,
) -> (String, String, String) {
    let title = match kind {
        ItemKind::Folder => format!("Move the folder {} to the Trash?", quoted(name)),
        ItemKind::Link => format!("Move the link {} to the Trash?", quoted(name)),
        ItemKind::File | ItemKind::Other => format!("Move {} to the Trash?", quoted(name)),
    };
    let mut facts = vec![storage_size(measured.bytes)];
    if kind == ItemKind::Folder {
        facts.push(match measured.items {
            0 => "empty".to_string(),
            1 => "1 item inside".to_string(),
            many => format!("{} items inside", count(many)),
        });
    }
    facts.push(show(folder).text);
    let restore =
        |what: &str| format!("You can restore {what} from the Trash in your file manager.");
    let space = "The space comes back only when you empty the Trash.";
    let body = match (kind, measured.other_names) {
        (ItemKind::Link, _) => {
            "Only the link moves. What it points to stays where it is.".to_string()
        }
        (ItemKind::Folder, false) => format!(
            "Everything inside goes with it. {} {space}",
            restore("the folder")
        ),
        (ItemKind::Folder, true) => format!(
            "Everything inside goes with it. {} Some files inside have other names on the drive, so emptying the Trash won't free all of their space.",
            restore("the folder")
        ),
        (ItemKind::File, true) => format!(
            "{} This file has other names on the drive, so emptying the Trash won't free its space.",
            restore("it")
        ),
        (ItemKind::Other, true) => format!(
            "{} It has other names on the drive, so emptying the Trash won't free its space.",
            restore("it")
        ),
        (ItemKind::File | ItemKind::Other, false) => format!("{} {space}", restore("it")),
    };
    (title, facts.join(" \u{b7} "), body)
}

/// "Checking “x”…".
pub fn checking(name: &[u8]) -> String {
    format!("Checking {}\u{2026}", quoted(name))
}

/// "Moving “x” to the Trash…".
pub fn moving(name: &[u8]) -> String {
    format!("Moving {} to the Trash\u{2026}", quoted(name))
}

/// The bar when the check has not answered for too long.
pub fn check_stalled() -> String {
    "The drive isn't answering. Nothing was moved.".to_string()
}

/// The bar when the move has not answered for too long.
pub fn move_stalled(name: &[u8]) -> String {
    format!(
        "The drive isn't answering. Tidewise can't tell whether {} was moved. Look in this folder and in the Trash.",
        quoted(name)
    )
}

/// A press on a drive whose old thread has not ended.
pub fn still_waiting() -> String {
    "Tidewise is still waiting for this drive.".to_string()
}

/// The Done bar: "“x” is in the Trash. …".
pub fn done(name: &[u8], kind: ItemKind, other_names: bool) -> String {
    let rest = match (kind, other_names) {
        (_, false) => "Empty the Trash to free its space.",
        (ItemKind::Folder, true) => {
            "Some files inside have other names on the drive, so emptying the Trash won't free all of their space."
        }
        (_, true) => "It has other names on the drive, so emptying the Trash won't free its space.",
    };
    format!("{} is in the Trash. {rest}", quoted(name))
}

/// The item is not what the list showed.
pub fn changed(name: &[u8], kind: ItemKind) -> Text {
    Text {
        title: format!("{} changed, so it was left alone", quoted(name)),
        body: format!(
            "It isn't the same {} as when you selected it. Nothing was moved. Look at the folder again before you decide.",
            noun(kind)
        ),
    }
}

/// The system said no.
pub fn failed(kind: ItemKind, why: &Why) -> Text {
    let word = noun(kind);
    let reason = match why {
        Why::ReadOnly | Why::Failed(io::ErrorKind::ReadOnlyFilesystem) => {
            "The drive can only be read, not changed."
        }
        Why::Failed(io::ErrorKind::PermissionDenied) => "You aren't allowed to change this.",
        Why::Failed(io::ErrorKind::StorageFull) => "The drive is full, so the Trash can't take it.",
        Why::Failed(_)
        | Why::BadPath
        | Why::Root
        | Why::Home
        | Why::HoldsHome
        | Why::Hidden
        | Why::MainFolder
        | Why::HoldsMainFolder
        | Why::MountPoint
        | Why::HoldsMount
        | Why::Trash
        | Why::OutsideHome
        | Why::NotALocalDrive
        | Why::WindowsSystem
        | Why::WindowsDrive
        | Why::UnknownMainFolders
        | Why::NotYours
        | Why::OthersCanWrite
        | Why::Unreadable
        | Why::TooDeep
        | Why::OwnerCannotWrite
        | Why::ParentNotWritable
        | Why::OtherDevice
        | Why::TrashOnOtherDevice
        | Why::BadTrash(_)
        | Why::NoTrash => "Something went wrong.",
    };
    Text {
        title: format!("The {word} couldn't be moved to the Trash"),
        body: format!("{reason} The {word} is still where it was."),
    }
}

/// The drive was gone before anything was tried.
pub fn drive_gone() -> Text {
    Text {
        title: "The drive was disconnected".to_string(),
        body: "Nothing was moved.".to_string(),
    }
}

/// The move ended and it cannot be said where the item is.
pub fn cant_tell(name: &[u8], kind: ItemKind, unsure: &Unsure) -> Text {
    match unsure {
        Unsure::DriveGone => Text {
            title: "The drive was disconnected during the move".to_string(),
            body: format!(
                "Tidewise can't tell whether the {} was moved. Plug the drive in again, then look in this folder and in the Trash.",
                noun(kind)
            ),
        },
        Unsure::AnotherItemMoved { .. } => Text {
            title: "Something else was moved".to_string(),
            body: format!(
                "Another item took the name {} at the last moment, and that one is now in the Trash. You can restore it from the Trash in your file manager.",
                quoted(name)
            ),
        },
        Unsure::InNeitherPlace => Text {
            title: format!("Tidewise can't find {} any more", quoted(name)),
            body:
                "It is neither in its folder nor in the Trash. Another program may have moved it."
                    .to_string(),
        },
        Unsure::NoAnswer => Text {
            title: format!("Tidewise couldn't check where {} is", quoted(name)),
            body: "Look in its folder and in the Trash.".to_string(),
        },
    }
}

/// The thread of the move could not be started.
pub fn not_started(name: &[u8]) -> Text {
    Text {
        title: format!("{} wasn't moved", quoted(name)),
        body: "Tidewise couldn't start the move. It is still where it was.".to_string(),
    }
}

/// The move was refused after the person confirmed.
pub fn refused_after(name: &[u8], why: &Why, itself: bool) -> Text {
    Text {
        title: format!("{} wasn't moved", quoted(name)),
        body: why_not(why, itself),
    }
}

/// The lines under "Show technical details": the path, the reason's name and the system's error kind.
pub fn technical(path: &[u8], reason: Option<&Why>) -> String {
    let mut lines = vec![format!("Path: {}", show(path).text)];
    if let Some(why) = reason {
        lines.push(format!("Reason: {why:?}"));
        if let Some(kind) = error_kind_of(why) {
            lines.push(format!("Error kind: {kind:?}"));
        }
    }
    lines.join("\n")
}

/// The system's error kind, when the reason carries one.
pub fn error_kind_of(why: &Why) -> Option<io::ErrorKind> {
    match why {
        Why::Failed(kind) => Some(*kind),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
