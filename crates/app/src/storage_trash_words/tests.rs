use std::ffi::OsString;
use std::path::PathBuf;

use tidewise_core::trash::BadTrash;

use super::*;

/// Every reason, so that each is shown to have words. The match in `why_not` is what makes a new one fail to compile.
fn every_why() -> Vec<Why> {
    vec![
        Why::BadPath,
        Why::Root,
        Why::Home,
        Why::HoldsHome,
        Why::Hidden,
        Why::MainFolder,
        Why::HoldsMainFolder,
        Why::MountPoint,
        Why::HoldsMount,
        Why::Trash,
        Why::OutsideHome,
        Why::NotALocalDrive,
        Why::WindowsSystem,
        Why::WindowsDrive,
        Why::UnknownMainFolders,
        Why::NotYours,
        Why::OthersCanWrite,
        Why::Unreadable,
        Why::TooDeep,
        Why::OwnerCannotWrite,
        Why::ParentNotWritable,
        Why::OtherDevice,
        Why::TrashOnOtherDevice,
        Why::ReadOnly,
        Why::BadTrash(BadTrash::NotSticky),
        Why::BadTrash(BadTrash::Unreadable),
        Why::NoTrash,
        Why::Failed(io::ErrorKind::PermissionDenied),
    ]
}

#[test]
fn every_reason_has_words_in_the_one_voice() {
    for why in every_why() {
        for itself in [true, false] {
            let words = why_not(&why, itself);
            assert!(words.ends_with('.'), "{why:?}: {words:?}");
            assert!(words.len() > 20, "{why:?}: {words:?}");
            assert!(!words.contains("  "), "{why:?}");
        }
    }
}

#[test]
fn the_reasons_use_the_agreed_sentences() {
    let said = |why: Why| why_not(&why, true);
    let outside = "This is outside your home folder, so Tidewise doesn't move it. To remove an app, use Apps.";
    for why in [Why::OutsideHome, Why::Root, Why::HoldsHome] {
        assert_eq!(said(why), outside);
    }
    assert_eq!(
        said(Why::Hidden),
        "Hidden files and folders hold your apps' settings and data, so Tidewise doesn't move them."
    );
    assert_eq!(
        said(Why::MainFolder),
        "Your desktop expects this folder to be here. You can move what is inside it."
    );
    assert_eq!(
        said(Why::HoldsMainFolder),
        "One of your main folders, such as Documents, is inside. Your desktop expects it to be here."
    );
    assert_eq!(
        said(Why::Home),
        "This is your home folder. You can move what is inside it."
    );
    assert_eq!(said(Why::MountPoint), "A drive is connected here.");
    assert_eq!(
        said(Why::HoldsMount),
        "Another drive is connected inside this folder."
    );
    assert_eq!(
        said(Why::Trash),
        "The Trash is here, so this stays where it is. To empty the Trash, use Clean up."
    );
    assert_eq!(
        said(Why::NotALocalDrive),
        "Tidewise can't use the Trash on this kind of drive."
    );
    assert_eq!(
        said(Why::WindowsSystem),
        "Windows keeps this for itself, so Tidewise doesn't move it."
    );
    assert_eq!(
        said(Why::WindowsDrive),
        "Windows is installed on this drive, so Tidewise doesn't move anything on it."
    );
    assert_eq!(
        said(Why::UnknownMainFolders),
        "Tidewise couldn't tell which folders are your main ones, so it doesn't move anything."
    );
    assert_eq!(
        said(Why::OthersCanWrite),
        "Other users can change files inside, so the Trash couldn't be emptied safely afterwards."
    );
    assert_eq!(
        said(Why::Unreadable),
        "Tidewise couldn't look at all of this, so it leaves it alone."
    );
    assert_eq!(
        said(Why::TooDeep),
        "The folders inside go too deep, so the Trash couldn't be emptied afterwards."
    );
    assert_eq!(
        said(Why::ParentNotWritable),
        "The folder this is in can't be changed, so nothing can be moved out of it."
    );
    assert_eq!(
        said(Why::OtherDevice),
        "Part of this is stored separately on the drive, so the Trash couldn't be emptied afterwards."
    );
    assert_eq!(
        said(Why::TrashOnOtherDevice),
        "This is stored in a separate part of the drive, which the Trash can't reach."
    );
    assert_eq!(
        said(Why::ReadOnly),
        "This drive can only be read, not changed."
    );
    assert_eq!(
        said(Why::NoTrash),
        "This drive doesn't let you make a Trash on it, so nothing can be moved there safely."
    );
    assert_eq!(
        said(Why::BadTrash(BadTrash::IsALink)),
        "The Trash on this drive isn't safe to use, so nothing can be moved there."
    );
    let unsure = "Tidewise couldn't check this, so it leaves it alone.";
    assert_eq!(said(Why::BadPath), unsure);
    assert_eq!(said(Why::Failed(io::ErrorKind::Other)), unsure);
}

#[test]
fn the_item_and_what_is_inside_it_are_told_apart() {
    assert_eq!(
        why_not(&Why::NotYours, true),
        "This belongs to another user."
    );
    assert_eq!(
        why_not(&Why::NotYours, false),
        "Some files inside belong to another user, so the Trash couldn't be emptied afterwards."
    );
    assert_eq!(
        why_not(&Why::OwnerCannotWrite, true),
        "This folder is read-only, so the Trash couldn't be emptied afterwards."
    );
    assert_eq!(
        why_not(&Why::OwnerCannotWrite, false),
        "Some folders inside are read-only, so the Trash couldn't be emptied afterwards."
    );
}

#[test]
fn the_nouns() {
    assert_eq!(noun(ItemKind::File), "file");
    assert_eq!(noun(ItemKind::Folder), "folder");
    assert_eq!(noun(ItemKind::Link), "link");
    assert_eq!(noun(ItemKind::Other), "item");
}

fn measured(bytes: u64, items: u64) -> Measured {
    Measured {
        bytes,
        items,
        other_names: false,
    }
}

#[test]
fn the_question_for_a_file_is_card_seven() {
    let (title, facts, body) = question(
        b"linux-installer.iso",
        ItemKind::File,
        b"/home/you/Downloads",
        measured(4_100_000_000, 0),
    );
    assert_eq!(
        title,
        "Move \u{201c}linux-installer.iso\u{201d} to the Trash?"
    );
    assert_eq!(facts, "4.1 GB \u{b7} /home/you/Downloads");
    assert_eq!(
        body,
        "You can restore it from the Trash in your file manager. The space comes back only when you empty the Trash."
    );
}

#[test]
fn the_question_for_a_folder_counts_what_is_inside() {
    let ask = |items| {
        question(
            b"Old phone",
            ItemKind::Folder,
            b"/home/you/Videos",
            measured(5_200_000_000, items),
        )
    };
    let (title, facts, body) = ask(1_820);
    assert_eq!(
        title,
        "Move the folder \u{201c}Old phone\u{201d} to the Trash?"
    );
    assert_eq!(
        facts,
        "5.2 GB \u{b7} 1,820 items inside \u{b7} /home/you/Videos"
    );
    assert_eq!(
        body,
        "Everything inside goes with it. You can restore the folder from the Trash in your file manager. The space comes back only when you empty the Trash."
    );
    assert_eq!(
        ask(1).1,
        "5.2 GB \u{b7} 1 item inside \u{b7} /home/you/Videos"
    );
    assert_eq!(ask(0).1, "5.2 GB \u{b7} empty \u{b7} /home/you/Videos");
}

#[test]
fn a_link_moves_alone_and_anything_else_is_asked_plainly() {
    let (title, _, body) = question(b"shortcut", ItemKind::Link, b"/home/you", measured(0, 0));
    assert_eq!(
        title,
        "Move the link \u{201c}shortcut\u{201d} to the Trash?"
    );
    assert_eq!(
        body,
        "Only the link moves. What it points to stays where it is."
    );
    let (title, _, body) = question(b"fifo", ItemKind::Other, b"/home/you", measured(0, 0));
    assert_eq!(title, "Move \u{201c}fifo\u{201d} to the Trash?");
    assert!(body.starts_with("You can restore it from the Trash"));
}

#[test]
fn a_file_with_other_names_does_not_promise_the_space() {
    let mut found = measured(1_000_000, 0);
    found.other_names = true;
    let (_, _, body) = question(b"a", ItemKind::File, b"/home/you", found);
    assert_eq!(
        body,
        "You can restore it from the Trash in your file manager. This file has other names on the drive, so emptying the Trash won't free its space."
    );
    let (_, _, body) = question(b"a", ItemKind::Folder, b"/home/you", found);
    assert!(body.contains("Some files inside have other names on the drive"));
    assert!(!body.contains("The space comes back only when you empty the Trash"));
}

#[test]
fn names_are_made_safe_to_show() {
    let (title, facts, _) = question(
        b"bad\nname\xff",
        ItemKind::File,
        b"/home/you/a\tb",
        measured(10, 0),
    );
    assert!(!title.contains('\n') && !facts.contains('\t'));
    assert!(title.contains('\u{fffd}'));
    assert!(checking(b"x\ny").contains('\u{fffd}'));
}

#[test]
fn the_steps_in_the_bar() {
    assert_eq!(checking(b"a.iso"), "Checking \u{201c}a.iso\u{201d}\u{2026}");
    assert_eq!(
        moving(b"a.iso"),
        "Moving \u{201c}a.iso\u{201d} to the Trash\u{2026}"
    );
    assert_eq!(
        check_stalled(),
        "The drive isn't answering. Nothing was moved."
    );
    assert_eq!(
        move_stalled(b"a.iso"),
        "The drive isn't answering. Tidewise can't tell whether \u{201c}a.iso\u{201d} was moved. Look in this folder and in the Trash."
    );
    assert_eq!(still_waiting(), "Tidewise is still waiting for this drive.");
}

#[test]
fn done_names_the_kind_and_the_space() {
    assert_eq!(
        done(b"a.iso", ItemKind::File, false),
        "\u{201c}a.iso\u{201d} is in the Trash. Empty the Trash to free its space."
    );
    assert!(done(b"a.iso", ItemKind::File, true).contains("other names"));
    assert!(!done(b"a.iso", ItemKind::File, true).contains("Empty the Trash to free"));
}

#[test]
fn changed_says_the_kind() {
    let found = changed(b"a.iso", ItemKind::File);
    assert_eq!(
        found.title,
        "\u{201c}a.iso\u{201d} changed, so it was left alone"
    );
    assert_eq!(
        found.body,
        "It isn't the same file as when you selected it. Nothing was moved. Look at the folder again before you decide."
    );
    assert!(changed(b"d", ItemKind::Folder).body.contains("same folder"));
    assert!(changed(b"l", ItemKind::Link).body.contains("same link"));
}

#[test]
fn a_failure_gives_its_reason_and_ends_with_where_the_item_is() {
    let read_only = failed(ItemKind::File, &Why::ReadOnly);
    assert_eq!(read_only.title, "The file couldn't be moved to the Trash");
    assert_eq!(
        read_only.body,
        "The drive can only be read, not changed. The file is still where it was."
    );
    let cases = [
        (
            Why::Failed(io::ErrorKind::ReadOnlyFilesystem),
            "The drive can only be read, not changed.",
        ),
        (
            Why::Failed(io::ErrorKind::PermissionDenied),
            "You aren't allowed to change this.",
        ),
        (
            Why::Failed(io::ErrorKind::StorageFull),
            "The drive is full, so the Trash can't take it.",
        ),
        (Why::Failed(io::ErrorKind::Other), "Something went wrong."),
        (Why::NoTrash, "Something went wrong."),
    ];
    for (why, reason) in cases {
        let found = failed(ItemKind::Folder, &why);
        assert_eq!(found.title, "The folder couldn't be moved to the Trash");
        assert_eq!(
            found.body,
            format!("{reason} The folder is still where it was.")
        );
    }
}

#[test]
fn the_drive_going_has_two_wordings() {
    assert_eq!(
        drive_gone(),
        Text {
            title: "The drive was disconnected".into(),
            body: "Nothing was moved.".into()
        }
    );
    let during = cant_tell(b"a.iso", ItemKind::File, &Unsure::DriveGone);
    assert_eq!(during.title, "The drive was disconnected during the move");
    assert_eq!(
        during.body,
        "Tidewise can't tell whether the file was moved. Plug the drive in again, then look in this folder and in the Trash."
    );
    assert!(
        cant_tell(b"a", ItemKind::Link, &Unsure::DriveGone)
            .body
            .contains("whether the link was moved")
    );
}

#[test]
fn the_three_other_ways_it_can_end_unsure() {
    let another = Unsure::AnotherItemMoved {
        trash: PathBuf::from("/t"),
        name: OsString::from("a.iso"),
    };
    let found = cant_tell(b"a.iso", ItemKind::File, &another);
    assert_eq!(found.title, "Something else was moved");
    assert_eq!(
        found.body,
        "Another item took the name \u{201c}a.iso\u{201d} at the last moment, and that one is now in the Trash. You can restore it from the Trash in your file manager."
    );
    let neither = cant_tell(b"a.iso", ItemKind::File, &Unsure::InNeitherPlace);
    assert_eq!(
        neither.title,
        "Tidewise can't find \u{201c}a.iso\u{201d} any more"
    );
    assert_eq!(
        neither.body,
        "It is neither in its folder nor in the Trash. Another program may have moved it."
    );
    let none = cant_tell(b"a.iso", ItemKind::File, &Unsure::NoAnswer);
    assert_eq!(
        none.title,
        "Tidewise couldn't check where \u{201c}a.iso\u{201d} is"
    );
    assert_eq!(none.body, "Look in its folder and in the Trash.");
}

#[test]
fn a_refusal_after_the_confirm_says_it_was_not_moved_and_why() {
    let found = refused_after(b"a.iso", &Why::ParentNotWritable, true);
    assert_eq!(found.title, "\u{201c}a.iso\u{201d} wasn't moved");
    assert_eq!(found.body, why_not(&Why::ParentNotWritable, true));
}

#[test]
fn the_technical_lines_have_the_path_the_reason_and_the_error_kind() {
    let found = technical(
        b"/home/you/a.iso",
        Some(&Why::Failed(io::ErrorKind::PermissionDenied)),
    );
    assert!(found.contains("/home/you/a.iso"));
    assert!(found.contains("Failed"));
    assert!(found.contains("PermissionDenied"));
    assert_eq!(
        error_kind_of(&Why::Failed(io::ErrorKind::StorageFull)),
        Some(io::ErrorKind::StorageFull)
    );
    assert_eq!(error_kind_of(&Why::ReadOnly), None);
    assert!(!technical(b"/a", None).contains("Reason"));
}

#[test]
fn a_move_that_could_not_start_says_so_and_where_the_item_is() {
    let found = not_started(b"a.iso");
    assert_eq!(found.title, "\u{201c}a.iso\u{201d} wasn't moved");
    assert_eq!(
        found.body,
        "Tidewise couldn't start the move. It is still where it was."
    );
}
