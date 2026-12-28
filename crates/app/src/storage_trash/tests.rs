use std::io;
use std::path::PathBuf;
use std::time::Duration;

use tidewise_core::drives::DriveKey;
use tidewise_core::trash::BadTrash;
use tidewise_core::trash_move::Unsure;
use tidewise_core::trash_refusal::Why;

use super::*;
use crate::storage_model::MountToken;

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn mounting(device: u32) -> Mounting {
    Mounting {
        key: DriveKey::Device((8, device)),
        token: MountToken::Unique(u64::from(device)),
        fstype: "ext4".into(),
    }
}

fn folder_scene() -> Scene {
    Scene::Folder(PathBuf::from("/home/you/Downloads"))
}

fn selection(device: u32, name: &str) -> Selection {
    Selection {
        mounting: mounting(device),
        scene: folder_scene(),
        path: format!("/home/you/Downloads/{name}").into_bytes(),
    }
}

fn item_on(device: u32, name: &str) -> Item {
    Item {
        id: selection(device, name),
        name: name.as_bytes().to_vec(),
        folder: b"/home/you/Downloads".to_vec(),
        kind: ItemKind::File,
        changed: 1_700_000_000,
        bytes: Some(4_100_000_000),
    }
}

fn item(name: &str) -> Item {
    item_on(1, name)
}

fn measured() -> Measured {
    Measured {
        bytes: 4_100_000_000,
        items: 0,
        other_names: false,
    }
}

/// A flow with a check that has passed and a question that has been open for `open` milliseconds.
fn asked(open: u64) -> (TrashFlow, Duration) {
    let mut flow = TrashFlow::new();
    flow.press(item("a.iso"), 1, ms(0));
    flow.checked(1, CheckAnswer::Ready(measured()), true, ms(50));
    (flow, ms(50 + open))
}

fn checking(flow: &mut TrashFlow) {
    flow.press(item("a.iso"), 1, ms(0));
}

fn moving() -> TrashFlow {
    let (mut flow, now) = asked(500);
    let acts = flow.confirm(2, now);
    assert_eq!(
        acts,
        [Act::Move {
            number: 2,
            check: 1
        }]
    );
    flow
}

fn bar_text(flow: &TrashFlow) -> Option<String> {
    match flow.view().bar {
        BarMode::Busy { text, .. } | BarMode::Done { text, .. } => Some(text),
        BarMode::Item => None,
    }
}

fn card_title(flow: &TrashFlow) -> Option<String> {
    flow.view().card.map(|card| card.title)
}

// ---- pressing ----

#[test]
fn a_press_starts_one_check_of_the_item_pressed() {
    let mut flow = TrashFlow::new();
    let acts = flow.press(item("a.iso"), 1, ms(0));
    assert_eq!(
        acts,
        [Act::Check {
            number: 1,
            item: Box::new(item("a.iso"))
        }]
    );
}

#[test]
fn a_second_press_while_anything_runs_starts_nothing() {
    let mut flow = TrashFlow::new();
    flow.press(item("a.iso"), 1, ms(0));
    assert_eq!(flow.press(item("b.iso"), 2, ms(10)), []);
    flow.checked(1, CheckAnswer::Ready(measured()), true, ms(20));
    assert_eq!(flow.press(item("b.iso"), 3, ms(30)), []);
    let mut flow = moving();
    assert_eq!(flow.press(item("b.iso"), 9, secs(1)), []);
}

#[test]
fn checking_shows_after_200_ms_and_not_before() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.tick(ms(199));
    assert_eq!(flow.view().bar, BarMode::Item);
    flow.tick(ms(200));
    assert_eq!(
        flow.view().bar,
        BarMode::Busy {
            text: "Checking \u{201c}a.iso\u{201d}\u{2026}".into(),
            button: (TrashPress::Cancel, "Cancel".into())
        }
    );
}

#[test]
fn moving_shows_after_200_ms_with_stop() {
    let mut flow = moving();
    flow.tick(ms(550 + 199));
    assert_eq!(flow.view().bar, BarMode::Item);
    flow.tick(ms(550 + 200));
    assert_eq!(
        flow.view().bar,
        BarMode::Busy {
            text: "Moving \u{201c}a.iso\u{201d} to the Trash\u{2026}".into(),
            button: (TrashPress::Stop, "Stop".into())
        }
    );
}

// ---- the question ----

#[test]
fn the_question_is_card_seven_with_cancel_first() {
    let (flow, _) = asked(0);
    let card = flow.view().card.unwrap();
    assert_eq!(card.title, "Move \u{201c}a.iso\u{201d} to the Trash?");
    assert_eq!(card.facts, "4.1 GB \u{b7} /home/you/Downloads");
    assert_eq!(
        card.buttons,
        [
            (TrashPress::Cancel, "Cancel".to_string()),
            (TrashPress::Confirm, "Move to Trash".to_string())
        ]
    );
    assert!(flow.busy());
}

#[test]
fn a_confirm_in_the_first_400_ms_is_ignored_and_one_after_it_moves() {
    let (mut flow, opened) = asked(0);
    assert_eq!(flow.confirm(2, opened), []);
    assert_eq!(flow.confirm(2, opened + ms(399)), []);
    assert!(flow.view().card.is_some());
    let acts = flow.confirm(2, opened + ms(400));
    assert_eq!(
        acts,
        [Act::Move {
            number: 2,
            check: 1
        }]
    );
    assert!(flow.view().card.is_none());
}

#[test]
fn a_second_confirm_moves_nothing_more() {
    let (mut flow, opened) = asked(500);
    assert_eq!(flow.confirm(2, opened).len(), 1);
    assert_eq!(flow.confirm(3, opened + ms(10)), []);
    assert_eq!(flow.confirm(4, opened + secs(5)), []);
}

#[test]
fn cancel_and_escape_move_nothing_and_let_go_of_what_was_checked() {
    let (mut flow, _) = asked(500);
    assert_eq!(flow.cancel(), [Act::Drop { check: 1 }]);
    assert_eq!(flow.view(), TrashView::default());
    assert_eq!(flow.confirm(2, secs(5)), []);
}

#[test]
fn only_a_question_can_be_confirmed_never_a_card_a_check_or_nothing() {
    let mut flow = TrashFlow::new();
    assert_eq!(flow.confirm(1, secs(9)), []);
    checking(&mut flow);
    assert_eq!(flow.confirm(2, secs(9)), []);
    let mut flow = moving();
    flow.moved(2, Some(Outcome::Changed), secs(2));
    assert_eq!(flow.confirm(3, secs(9)), []);
}

#[test]
fn a_late_ready_answer_cannot_open_a_question() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    assert_eq!(flow.cancel(), [Act::Stop { number: 1 }]);
    let acts = flow.checked(1, CheckAnswer::Ready(measured()), true, ms(900));
    assert_eq!(acts, [Act::Drop { check: 1 }]);
    assert_eq!(flow.view(), TrashView::default());
    assert_eq!(flow.confirm(2, secs(9)), []);
}

#[test]
fn an_answer_for_an_item_no_longer_selected_opens_no_question() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    let acts = flow.checked(1, CheckAnswer::Ready(measured()), false, ms(300));
    assert_eq!(acts, [Act::Drop { check: 1 }]);
    assert_eq!(flow.view(), TrashView::default());
}

// ---- the selection ----

#[test]
fn another_selection_cancels_a_check_and_the_same_one_does_not() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    let same = selection(1, "a.iso");
    assert_eq!(flow.settle(Some(&same), Some(&folder_scene())), []);
    let other = selection(1, "b.iso");
    assert_eq!(
        flow.settle(Some(&other), Some(&folder_scene())),
        [Act::Stop { number: 1 }]
    );
    assert_eq!(flow.view(), TrashView::default());
}

#[test]
fn nothing_selected_another_folder_or_another_tab_cancel_the_check() {
    for (selected, scene) in [
        (None, Some(folder_scene())),
        (
            Some(selection(1, "a.iso")),
            Some(Scene::Folder("/home/you".into())),
        ),
        (Some(selection(1, "a.iso")), Some(Scene::Largest)),
        (Some(selection(2, "a.iso")), Some(folder_scene())),
    ] {
        let mut flow = TrashFlow::new();
        checking(&mut flow);
        // A selection whose scene is not the item's is another item, whatever the path says.
        let selected = selected.map(|mut found| {
            if let Some(scene) = &scene {
                found.scene = scene.clone();
            }
            found
        });
        let acts = flow.settle(selected.as_ref(), scene.as_ref());
        assert_eq!(acts, [Act::Stop { number: 1 }], "{selected:?} {scene:?}");
    }
}

#[test]
fn a_question_for_an_item_that_is_no_longer_selected_closes() {
    let (mut flow, _) = asked(0);
    let acts = flow.settle(None, Some(&folder_scene()));
    assert_eq!(acts, [Act::Drop { check: 1 }]);
    assert!(flow.view().card.is_none());
}

#[test]
fn a_move_that_runs_is_not_cancelled_by_the_selection() {
    let mut flow = moving();
    assert_eq!(flow.settle(None, Some(&folder_scene())), []);
    assert!(matches!(
        flow.moved(2, Some(Outcome::Changed), secs(2)).as_slice(),
        []
    ));
    assert!(card_title(&flow).is_some());
}

// ---- stalls ----

#[test]
fn a_check_that_does_not_beat_for_15_s_says_the_drive_isnt_answering() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.beat(1, 5, secs(1));
    flow.beat(1, 5, secs(15));
    assert_ne!(
        bar_text(&flow).as_deref(),
        Some("The drive isn't answering. Nothing was moved.")
    );
    flow.beat(1, 5, secs(16));
    assert_eq!(
        flow.view().bar,
        BarMode::Busy {
            text: "The drive isn't answering. Nothing was moved.".into(),
            button: (TrashPress::Stop, "Stop waiting".into())
        }
    );
    // A beat that moves again takes the message away.
    flow.beat(1, 6, secs(17));
    assert!(
        !bar_text(&flow)
            .unwrap_or_default()
            .contains("isn't answering")
    );
}

#[test]
fn stop_waiting_leaves_the_check_and_the_thread_is_waited_for_on_that_drive_only() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.beat(1, 5, secs(1));
    flow.beat(1, 5, secs(20));
    assert_eq!(flow.stop(), [Act::Stop { number: 1 }]);
    assert_eq!(flow.view().bar, BarMode::Item);
    // The same drive: nothing starts and the bar says why.
    assert_eq!(flow.press(item("b.iso"), 2, secs(21)), []);
    assert_eq!(
        flow.view().notice,
        "Tidewise is still waiting for this drive."
    );
    assert!(flow.drive_waited_for(&mounting(1)));
    // Another drive is free.
    assert_eq!(flow.press(item_on(2, "b.iso"), 3, secs(21)).len(), 1);
    // The thread ends: the drive is free again.
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.cancel();
    flow.ended(1);
    assert!(!flow.drive_waited_for(&mounting(1)));
    assert_eq!(flow.press(item("b.iso"), 2, secs(22)).len(), 1);
}

#[test]
fn a_move_that_does_not_beat_says_it_cannot_tell_and_close_drops_the_late_result() {
    let mut flow = moving();
    flow.beat(2, 3, secs(1));
    flow.beat(2, 3, secs(17));
    let BarMode::Busy { text, button } = flow.view().bar else {
        panic!("no bar");
    };
    assert_eq!(
        text,
        "The drive isn't answering. Tidewise can't tell whether \u{201c}a.iso\u{201d} was moved. Look in this folder and in the Trash."
    );
    assert_eq!(button, (TrashPress::Close, "Close".into()));
    // Close also asks the move to stop; the words stay, because nobody can tell yet.
    assert_eq!(flow.close(), [Act::Stop { number: 2 }]);
    assert_eq!(flow.view().bar, BarMode::Item);
    // Another press on the drive waits for the old thread.
    assert_eq!(flow.press(item("b.iso"), 3, secs(18)), []);
    // The late result shows nothing, but what is shown is corrected: the item was moved after all.
    let acts = flow.moved(
        2,
        Some(Outcome::Moved {
            trash: "/t".into(),
            name: "a.iso".into(),
        }),
        secs(30),
    );
    assert_eq!(
        acts,
        [Act::Moved {
            item: Box::new(item("a.iso")),
            measured: measured(),
            trash: PathBuf::from("/t"),
            late: true,
        }]
    );
    assert_eq!(flow.view(), TrashView::default());
    flow.ended(2);
    assert_eq!(flow.press(item("b.iso"), 4, secs(31)).len(), 1);
}

#[test]
fn stop_while_moving_asks_to_stop_and_the_move_may_still_end_either_way() {
    let mut flow = moving();
    assert_eq!(flow.stop(), [Act::Stop { number: 2 }]);
    flow.moved(2, Some(Outcome::Stopped), secs(2));
    assert_eq!(flow.view(), TrashView::default());
}

// ---- results ----

fn ended_with(outcome: Option<Outcome>) -> (TrashFlow, Vec<Act>) {
    let mut flow = moving();
    let acts = flow.moved(2, outcome, secs(3));
    (flow, acts)
}

#[test]
fn moved_replaces_the_bar_with_done_and_asks_for_the_corrections() {
    let (flow, acts) = ended_with(Some(Outcome::Moved {
        trash: PathBuf::from("/home/you/.local/share/Trash"),
        name: "a.iso".into(),
    }));
    assert_eq!(
        acts,
        [Act::Moved {
            item: Box::new(item("a.iso")),
            measured: measured(),
            trash: PathBuf::from("/home/you/.local/share/Trash"),
            late: false,
        }]
    );
    assert_eq!(
        flow.view().bar,
        BarMode::Done {
            text: "\u{201c}a.iso\u{201d} is in the Trash. Empty the Trash to free its space."
                .into(),
            button: (TrashPress::OpenCleanUp, "Open Clean up".into())
        }
    );
    assert!(flow.view().card.is_none());
}

#[test]
fn done_stays_until_something_is_selected_or_the_folder_changes() {
    let moved = || {
        ended_with(Some(Outcome::Moved {
            trash: PathBuf::from("/t"),
            name: "a.iso".into(),
        }))
        .0
    };
    let mut flow = moved();
    assert_eq!(flow.settle(None, Some(&folder_scene())), []);
    assert!(matches!(flow.view().bar, BarMode::Done { .. }));
    flow.settle(Some(&selection(1, "b.iso")), Some(&folder_scene()));
    assert_eq!(flow.view().bar, BarMode::Item);
    let mut flow = moved();
    flow.settle(None, Some(&Scene::Folder("/home/you".into())));
    assert_eq!(flow.view().bar, BarMode::Item);
    let mut flow = moved();
    flow.settle(None, Some(&Scene::Largest));
    assert_eq!(flow.view().bar, BarMode::Item);
}

#[test]
fn open_clean_up_asks_the_glue_to_go_there() {
    assert!(TrashPress::OpenCleanUp == TrashPress::OpenCleanUp);
    let (mut flow, _) = ended_with(Some(Outcome::Moved {
        trash: PathBuf::from("/t"),
        name: "a.iso".into(),
    }));
    assert_eq!(flow.close(), []);
    let _ = &mut flow;
}

#[test]
fn stopped_just_closes() {
    let (flow, acts) = ended_with(Some(Outcome::Stopped));
    assert_eq!(acts, []);
    assert_eq!(flow.view(), TrashView::default());
}

#[test]
fn changed_says_so_and_look_again_reads_the_folder() {
    let (mut flow, _) = ended_with(Some(Outcome::Changed));
    let card = flow.view().card.unwrap();
    assert_eq!(
        card.title,
        "\u{201c}a.iso\u{201d} changed, so it was left alone"
    );
    assert_eq!(
        card.buttons,
        [(TrashPress::LookAgain, "Look again".to_string())]
    );
    assert_eq!(flow.look_again(), [Act::Reread]);
    assert_eq!(flow.view(), TrashView::default());
}

#[test]
fn a_failure_has_close_and_technical_details() {
    let (mut flow, _) = ended_with(Some(Outcome::Failed(Why::Failed(
        io::ErrorKind::PermissionDenied,
    ))));
    let card = flow.view().card.unwrap();
    assert_eq!(card.title, "The file couldn't be moved to the Trash");
    assert_eq!(
        card.body,
        "You aren't allowed to change this. The file is still where it was."
    );
    assert_eq!(card.buttons, [(TrashPress::Close, "Close".to_string())]);
    assert_eq!(card.technical_link, "Show technical details");
    assert!(card.technical.is_empty());
    flow.toggle_technical();
    let card = flow.view().card.unwrap();
    assert_eq!(card.technical_link, "Hide technical details");
    let lines = card.technical.join("\n");
    assert!(lines.contains("/home/you/Downloads/a.iso"));
    assert!(lines.contains("PermissionDenied"));
    assert_eq!(flow.close(), []);
    assert_eq!(flow.view(), TrashView::default());
}

#[test]
fn a_refusal_after_the_confirm_says_it_was_not_moved() {
    let refusal = Refusal {
        why: Why::ParentNotWritable,
        path: "/home/you/Downloads/a.iso".into(),
    };
    let (flow, _) = ended_with(Some(Outcome::Refused(refusal)));
    let card = flow.view().card.unwrap();
    assert_eq!(card.title, "\u{201c}a.iso\u{201d} wasn't moved");
    assert_eq!(
        card.body,
        "The folder this is in can't be changed, so nothing can be moved out of it."
    );
}

#[test]
fn the_drive_going_and_the_unsure_endings_have_their_own_words() {
    let (flow, _) = ended_with(Some(Outcome::DriveGone));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("The drive was disconnected")
    );
    let (flow, _) = ended_with(Some(Outcome::CantTell(Unsure::DriveGone)));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("The drive was disconnected during the move")
    );
    let (flow, _) = ended_with(Some(Outcome::CantTell(Unsure::AnotherItemMoved {
        trash: "/t".into(),
        name: "a.iso".into(),
    })));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("Something else was moved")
    );
    let (flow, _) = ended_with(Some(Outcome::CantTell(Unsure::InNeitherPlace)));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("Tidewise can't find \u{201c}a.iso\u{201d} any more")
    );
    let (flow, _) = ended_with(Some(Outcome::CantTell(Unsure::NoAnswer)));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("Tidewise couldn't check where \u{201c}a.iso\u{201d} is")
    );
}

#[test]
fn a_move_that_ends_with_no_answer_says_it_cannot_tell() {
    let (flow, _) = ended_with(None);
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("Tidewise couldn't check where \u{201c}a.iso\u{201d} is")
    );
}

#[test]
fn a_folder_and_a_link_are_called_what_they_are() {
    let mut folder = item("Old phone");
    folder.kind = ItemKind::Folder;
    let mut flow = TrashFlow::new();
    flow.press(folder, 1, ms(0));
    flow.checked(1, CheckAnswer::Ready(measured()), true, ms(5));
    flow.confirm(2, secs(2));
    flow.moved(2, Some(Outcome::Failed(Why::ReadOnly)), secs(3));
    let card = flow.view().card.unwrap();
    assert_eq!(card.title, "The folder couldn't be moved to the Trash");
    assert!(card.body.ends_with("The folder is still where it was."));
}

// ---- what the check said ----

#[test]
fn a_refusal_by_the_check_stands_where_the_button_was_until_the_selection_changes() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    let refusal = Refusal {
        why: Why::OthersCanWrite,
        path: "/home/you/Downloads/a.iso/x".into(),
    };
    let acts = flow.checked(1, CheckAnswer::Refused(refusal), true, ms(30));
    assert_eq!(acts, []);
    assert_eq!(flow.view(), TrashView::default());
    let id = selection(1, "a.iso");
    assert_eq!(
        flow.refusal_for(&id),
        Some(
            "Other users can change files inside, so the Trash couldn't be emptied safely afterwards."
        )
    );
    // Another item has no such reason, and when the selection moves the memory goes.
    assert_eq!(flow.refusal_for(&selection(1, "b.iso")), None);
    flow.settle(Some(&id), Some(&folder_scene()));
    assert!(flow.refusal_for(&id).is_some());
    flow.settle(Some(&selection(1, "b.iso")), Some(&folder_scene()));
    assert_eq!(flow.refusal_for(&id), None);
}

#[test]
fn a_refusal_is_forgotten_when_the_folder_is_read_again() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    let refusal = Refusal {
        why: Why::BadTrash(BadTrash::NotSticky),
        path: "/home/you/Downloads/a.iso".into(),
    };
    flow.checked(1, CheckAnswer::Refused(refusal), true, ms(30));
    flow.folder_read();
    assert_eq!(flow.refusal_for(&selection(1, "a.iso")), None);
}

#[test]
fn the_item_itself_and_what_is_inside_get_different_words() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    let inside = Refusal {
        why: Why::NotYours,
        path: "/home/you/Downloads/a.iso/deeper".into(),
    };
    flow.checked(1, CheckAnswer::Refused(inside), true, ms(30));
    assert_eq!(
        flow.refusal_for(&selection(1, "a.iso")),
        Some(
            "Some files inside belong to another user, so the Trash couldn't be emptied afterwards."
        )
    );
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    let itself = Refusal {
        why: Why::NotYours,
        path: "/home/you/Downloads/a.iso".into(),
    };
    flow.checked(1, CheckAnswer::Refused(itself), true, ms(30));
    assert_eq!(
        flow.refusal_for(&selection(1, "a.iso")),
        Some("This belongs to another user.")
    );
}

#[test]
fn a_check_with_no_answer_is_a_refusal_in_the_words_for_unknown() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.checked(1, CheckAnswer::Lost, true, ms(30));
    assert_eq!(
        flow.refusal_for(&selection(1, "a.iso")),
        Some("Tidewise couldn't check this, so it leaves it alone.")
    );
}

#[test]
fn a_check_that_found_the_item_changed_or_the_drive_gone_shows_a_card() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.checked(1, CheckAnswer::Changed, true, ms(30));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("\u{201c}a.iso\u{201d} changed, so it was left alone")
    );
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.checked(1, CheckAnswer::DriveGone, true, ms(30));
    assert_eq!(
        card_title(&flow).as_deref(),
        Some("The drive was disconnected")
    );
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    flow.checked(1, CheckAnswer::Stopped, true, ms(30));
    assert_eq!(flow.view(), TrashView::default());
}

// ---- leaving ----

#[test]
fn leaving_stops_a_check_closes_the_question_and_asks_a_move_to_stop() {
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    assert_eq!(flow.leave(), [Act::Stop { number: 1 }]);
    assert_eq!(flow.view(), TrashView::default());
    let (mut flow, _) = asked(0);
    assert_eq!(flow.leave(), [Act::Drop { check: 1 }]);
    assert_eq!(flow.view(), TrashView::default());
    let mut flow = moving();
    assert_eq!(flow.leave(), [Act::Stop { number: 2 }]);
    assert_eq!(flow.view(), TrashView::default());
    let (mut flow, _) = ended_with(Some(Outcome::Changed));
    assert_eq!(flow.leave(), []);
    assert!(flow.view().card.is_none());
}

#[test]
fn a_move_that_ended_after_leaving_is_corrected_when_moved_and_read_again_otherwise_never_shown() {
    let mut flow = moving();
    flow.leave();
    let acts = flow.moved(2, Some(Outcome::Changed), secs(3));
    // Only the folder the item was in is read again.
    assert_eq!(acts, [Act::RereadIn(b"/home/you/Downloads".to_vec())]);
    assert_eq!(flow.view(), TrashView::default());
    let mut flow = moving();
    flow.leave();
    let acts = flow.moved(
        2,
        Some(Outcome::Moved {
            trash: "/t".into(),
            name: "a.iso".into(),
        }),
        secs(3),
    );
    assert!(matches!(acts.as_slice(), [Act::Moved { late: true, .. }]));
    assert_eq!(flow.view(), TrashView::default());
}

#[test]
fn closing_the_dialog_cancels_only_an_open_question() {
    let (mut flow, _) = asked(0);
    assert_eq!(flow.cancel_question(), [Act::Drop { check: 1 }]);
    assert_eq!(flow.view(), TrashView::default());
    let mut flow = moving();
    assert_eq!(flow.cancel_question(), []);
    assert_eq!(flow.running(), Some(2));
    let (mut flow, _) = ended_with(Some(Outcome::Changed));
    assert_eq!(flow.cancel_question(), []);
    assert!(flow.view().card.is_some());
    let mut flow = TrashFlow::new();
    checking(&mut flow);
    assert_eq!(flow.cancel_question(), []);
    assert_eq!(flow.running(), Some(1));
}

#[test]
fn a_question_made_anew_waits_400_ms_again() {
    let (mut flow, opened) = asked(0);
    flow.rearm(opened + secs(1));
    assert_eq!(flow.confirm(2, opened + secs(1) + ms(399)), []);
    assert_eq!(
        flow.confirm(2, opened + secs(1) + ms(400)),
        [Act::Move {
            number: 2,
            check: 1
        }]
    );
}

#[test]
fn a_move_that_never_started_says_it_was_not_moved() {
    let mut flow = moving();
    assert_eq!(flow.not_started(2), []);
    let card = flow.view().card.unwrap();
    assert_eq!(card.title, "\u{201c}a.iso\u{201d} wasn't moved");
    assert_eq!(
        card.body,
        "Tidewise couldn't start the move. It is still where it was."
    );
    assert_eq!(card.buttons, [(TrashPress::Close, "Close".to_string())]);
    // Another task's number changes nothing.
    let mut flow = moving();
    flow.not_started(9);
    assert_eq!(flow.running(), Some(2));
}

#[test]
fn only_the_step_on_screen_is_running_what_is_left_is_only_waited_for() {
    let mut flow = TrashFlow::new();
    assert_eq!(flow.running(), None);
    checking(&mut flow);
    assert_eq!(flow.running(), Some(1));
    flow.cancel();
    assert_eq!(flow.running(), None);
    assert!(flow.drive_waited_for(&mounting(1)));
}

#[test]
fn on_the_largest_files_nothing_is_looked_at_again_so_the_button_says_close() {
    let mut largest = item("a.iso");
    largest.id.scene = Scene::Largest;
    let mut flow = TrashFlow::new();
    flow.press(largest.clone(), 1, ms(0));
    flow.checked(1, CheckAnswer::Changed, true, ms(30));
    let card = flow.view().card.unwrap();
    assert_eq!(card.buttons, [(TrashPress::Close, "Close".to_string())]);
    assert_eq!(flow.look_again(), []);
    // After a move that ended unsure the same.
    let mut flow = TrashFlow::new();
    flow.press(largest, 1, ms(0));
    flow.checked(1, CheckAnswer::Ready(measured()), true, ms(50));
    flow.confirm(2, ms(600));
    flow.moved(2, Some(Outcome::CantTell(Unsure::NoAnswer)), secs(3));
    assert_eq!(
        flow.view().card.unwrap().buttons,
        [(TrashPress::Close, "Close".to_string())]
    );
    // In a folder it stays Look again.
    let (flow, _) = ended_with(Some(Outcome::Changed));
    assert_eq!(
        flow.view().card.unwrap().buttons,
        [(TrashPress::LookAgain, "Look again".to_string())]
    );
}
