//! Fills the Storage bridge from what `storage_view` made. The real window (`storage_window`) and the layout tests both
//! call `fill`, so what the tests draw is what the person sees.
//!
//! A trap, seen once (9.2a hand check): `StorageBar` works its part widths out from `StorageBridge.parts` in a pure
//! callback. Slint re-runs that only when the *property* changes, and changing rows of a model in place does not change
//! the property. So `parts` is always given as a new model; the other lists are only read by `for` and by `.length`, which
//! do follow a model's own changes, and they are kept in place so that a repaint does not lose the keyboard focus.

use slint::{Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use tidewise_app::dropdown::{self, Placement};
use tidewise_app::list_scroll::offset_to_content_y;
use tidewise_app::storage_browse::{BrowseCard, BrowsePress};
use tidewise_app::storage_browse_view::{Bar, Crumb, Row, RowKind, shorten};
use tidewise_app::storage_largest::LargestView;
use tidewise_app::storage_trash::{BarMode, Slot, TrashPress};
use tidewise_app::storage_view::{Card, Colour, Press, StorageView, bar_widths};

use crate::{
    DropdownPlace, StorageBridge, StorageBrowseCardData, StorageBrowseKind, StorageBrowsePress,
    StorageBrowseRowData, StorageCardData, StorageColour, StorageCrumbData, StorageDriveData,
    StorageLargestCardData, StorageLegendData, StoragePartData, StoragePress, StorageRowData,
    StorageTrashButtonData, StorageTrashPress,
};

#[derive(Default)]
pub struct Lists {
    pub drives: Rc<VecModel<StorageDriveData>>,
    pub legend: Rc<VecModel<StorageLegendData>>,
    pub rows: Rc<VecModel<StorageRowData>>,
    pub browse_rows: Rc<VecModel<StorageBrowseRowData>>,
    pub largest_rows: Rc<VecModel<StorageBrowseRowData>>,
    /// The buttons and the technical lines of the card in the overlay (Move to Trash).
    pub trash_buttons: Rc<VecModel<StorageTrashButtonData>>,
    pub trash_technical: Rc<VecModel<SharedString>>,
    /// Counts the cards shown, so that each new one takes the keyboard focus.
    pub trash_focus: std::cell::Cell<i32>,
}

/// Gives the drop-downs their one rule: where the open list goes (`tidewise_app::dropdown::place`).
pub fn install_dropdown(place: &DropdownPlace<'_>) {
    place.on_y(|top, height, menu, window| place_of(top, height, menu, window).y);
    place.on_height(|top, height, menu, window| place_of(top, height, menu, window).height);
}

fn place_of(top: f32, height: f32, menu: f32, window: f32) -> Placement {
    dropdown::place(top, height, menu, window)
}

/// Gives the bridge its models and its one callback.
pub fn install(bridge: &StorageBridge<'_>, lists: &Lists) {
    bridge.set_drives(ModelRc::from(lists.drives.clone()));
    bridge.set_legend(ModelRc::from(lists.legend.clone()));
    bridge.set_rows(ModelRc::from(lists.rows.clone()));
    bridge.set_browse_rows(ModelRc::from(lists.browse_rows.clone()));
    bridge.set_largest_rows(ModelRc::from(lists.largest_rows.clone()));
    bridge.set_trash_buttons(ModelRc::from(lists.trash_buttons.clone()));
    bridge.set_trash_technical(ModelRc::from(lists.trash_technical.clone()));
    bridge.on_crumb_parts(|parts, chars| {
        let parts: Vec<Crumb> = (0..parts.row_count())
            .filter_map(|index| parts.row_data(index))
            .map(|part| Crumb {
                text: part.text.to_string(),
                depth: usize::try_from(part.depth).unwrap_or(0),
            })
            .collect();
        let shown = shorten(&parts, chars.max(0.0) as usize);
        ModelRc::new(VecModel::from(
            shown
                .into_iter()
                .map(|part| StorageCrumbData {
                    text: part.text.as_str().into(),
                    depth: part
                        .opens
                        .map_or(-1, |depth| i32::try_from(depth).unwrap_or(-1)),
                })
                .collect::<Vec<_>>(),
        ))
    });
    bridge.on_bar_widths(|parts, width| {
        let bytes: Vec<u64> = (0..parts.row_count())
            .filter_map(|index| parts.row_data(index))
            .map(|part| part.bytes as u64)
            .collect();
        let widths = bar_widths(&bytes, width.max(0.0) as u32);
        ModelRc::new(VecModel::from(
            widths
                .into_iter()
                .map(|width| width as f32)
                .collect::<Vec<f32>>(),
        ))
    });
}

pub fn press_data(press: Press) -> StoragePress {
    match press {
        Press::ScanAgain => StoragePress::ScanAgain,
        Press::Stop => StoragePress::Stop,
        Press::OpenCleanUp => StoragePress::OpenCleanUp,
        Press::Why => StoragePress::Why,
        Press::Close => StoragePress::Close,
        Press::ShowSystemDisk => StoragePress::ShowSystemDisk,
        Press::Technical => StoragePress::Technical,
        Press::DontSee => StoragePress::DontSee,
        Press::BrowseHome => StoragePress::BrowseHome,
        Press::BrowseRoot => StoragePress::BrowseRoot,
        Press::BrowseTop => StoragePress::BrowseTop,
    }
}

pub fn trash_press_data(press: TrashPress) -> StorageTrashPress {
    match press {
        TrashPress::Start => StorageTrashPress::Start,
        TrashPress::Confirm => StorageTrashPress::Confirm,
        TrashPress::Cancel => StorageTrashPress::Cancel,
        TrashPress::Stop => StorageTrashPress::Stop,
        TrashPress::Close => StorageTrashPress::Close,
        TrashPress::LookAgain => StorageTrashPress::LookAgain,
        TrashPress::Technical => StorageTrashPress::Technical,
        TrashPress::OpenCleanUp => StorageTrashPress::OpenCleanUp,
    }
}

pub fn trash_press_of(press: StorageTrashPress) -> TrashPress {
    match press {
        StorageTrashPress::Start => TrashPress::Start,
        StorageTrashPress::Confirm => TrashPress::Confirm,
        StorageTrashPress::Cancel => TrashPress::Cancel,
        StorageTrashPress::Stop => TrashPress::Stop,
        StorageTrashPress::Close => TrashPress::Close,
        StorageTrashPress::LookAgain => TrashPress::LookAgain,
        StorageTrashPress::Technical => TrashPress::Technical,
        StorageTrashPress::OpenCleanUp => TrashPress::OpenCleanUp,
    }
}

/// Move to Trash: the button or its reason, the steps in the bar, the card of the overlay.
fn fill_trash(
    bridge: &StorageBridge<'_>,
    lists: &Lists,
    view: &StorageView,
    before: Option<&StorageView>,
) {
    let trash = &view.trash;
    let (slot, reason) = match &trash.slot {
        Slot::Hidden => (0, ""),
        Slot::Button => (1, ""),
        Slot::Reason(text) => (2, text.as_str()),
    };
    bridge.set_trash_slot(slot);
    bridge.set_trash_reason(reason.into());
    let (mode, text, press, button) = match &trash.bar {
        BarMode::Item => (0, "", TrashPress::Cancel, ""),
        BarMode::Busy { text, button } => (1, text.as_str(), button.0, button.1.as_str()),
        BarMode::Done { text, button } => (2, text.as_str(), button.0, button.1.as_str()),
    };
    bridge.set_trash_bar(mode);
    bridge.set_trash_bar_text(text.into());
    bridge.set_trash_bar_press(trash_press_data(press));
    bridge.set_trash_bar_button(button.into());
    bridge.set_trash_notice(trash.notice.as_str().into());
    bridge.set_has_trash_card(trash.card.is_some());
    let card = trash.card.clone().unwrap_or_default();
    let old = before.and_then(|old| old.trash.card.as_ref());
    // A card that is another one than before takes the keyboard focus.
    if trash.card.is_some() && old.is_none_or(|old| old.title != card.title) {
        lists
            .trash_focus
            .set(lists.trash_focus.get().wrapping_add(1));
    }
    bridge.set_trash_focus_serial(lists.trash_focus.get());
    bridge.set_trash_title(card.title.as_str().into());
    bridge.set_trash_facts(card.facts.as_str().into());
    bridge.set_trash_body(card.body.as_str().into());
    sync(
        &lists.trash_buttons,
        card.buttons
            .iter()
            .map(|(press, text)| StorageTrashButtonData {
                press: trash_press_data(*press),
                text: text.as_str().into(),
            })
            .collect(),
    );
    bridge.set_trash_technical_link(card.technical_link.as_str().into());
    sync(
        &lists.trash_technical,
        card.technical
            .iter()
            .map(|line| line.as_str().into())
            .collect(),
    );
}

pub fn browse_press_data(press: BrowsePress) -> StorageBrowsePress {
    match press {
        BrowsePress::Back => StorageBrowsePress::Back,
        BrowsePress::Stop => StorageBrowsePress::Stop,
        BrowsePress::ReadAgain => StorageBrowsePress::ReadAgain,
    }
}

fn browse_card_data(card: &BrowseCard) -> StorageBrowseCardData {
    let at = |index: usize| card.buttons.get(index);
    StorageBrowseCardData {
        busy: card.busy,
        title: card.title.as_str().into(),
        body: strings(&card.body),
        first: at(0).map_or(StorageBrowsePress::Back, |(press, _)| {
            browse_press_data(*press)
        }),
        first_text: at(0).map_or_else(SharedString::default, |(_, text)| text.as_str().into()),
        second: at(1).map_or(StorageBrowsePress::Back, |(press, _)| {
            browse_press_data(*press)
        }),
        second_text: at(1).map_or_else(SharedString::default, |(_, text)| text.as_str().into()),
        has_first: at(0).is_some(),
        has_second: at(1).is_some(),
    }
}

/// The browsing part of the bridge.
fn fill_browse(
    bridge: &StorageBridge<'_>,
    lists: &Lists,
    view: &StorageView,
    before: Option<&StorageView>,
) {
    bridge.set_browsing(view.browse.is_some());
    let Some(browse) = &view.browse else {
        return;
    };
    let old = before.and_then(|old| old.browse.as_ref());
    let crumbs: Vec<StorageCrumbData> = browse
        .crumbs
        .iter()
        .map(|part| StorageCrumbData {
            text: part.text.as_str().into(),
            depth: i32::try_from(part.depth).unwrap_or(0),
        })
        .collect();
    // A new model each time the path changes: a pure callback reads it (see the note at the top of this file).
    if old.is_none_or(|old| old.crumbs != browse.crumbs) {
        bridge.set_crumbs(ModelRc::new(VecModel::from(crumbs)));
    }
    bridge.set_browse_summary(browse.summary.as_str().into());
    bridge.set_browse_reading(browse.reading);
    bridge.set_browse_focus_serial(i32::try_from(browse.focus_serial).unwrap_or(i32::MAX));
    bridge.set_has_browse_card(browse.card.is_some());
    if let Some(card) = &browse.card {
        bridge.set_browse_card(browse_card_data(card));
    }
    bridge.set_has_browse_notice(browse.notice.is_some());
    if let Some(card) = &browse.notice {
        bridge.set_browse_notice(browse_card_data(card));
    }
    sync(
        &lists.browse_rows,
        browse.rows.iter().map(row_data).collect(),
    );
    bridge.set_browse_more(browse.more.as_str().into());
    bridge.set_browse_scan_note(browse.scan_note.as_str().into());
    set_bar(bridge, &browse.bar);
    // The list is moved only when the model moved it: a click or a new list of rows never does.
    if old.is_none_or(|old| old.scroll_serial != browse.scroll_serial) {
        bridge.set_browse_content_y(offset_to_content_y(browse.scroll));
    }
}

/// A row of a list as the screen draws it (browsing and Largest files draw the same rows).
fn row_data(row: &Row) -> StorageBrowseRowData {
    StorageBrowseRowData {
        kind: match row.kind {
            RowKind::Folder => StorageBrowseKind::Folder,
            RowKind::File => StorageBrowseKind::File,
            RowKind::Link => StorageBrowseKind::Link,
            RowKind::Locked => StorageBrowseKind::Locked,
            RowKind::Drive => StorageBrowseKind::Drive,
            RowKind::Special => StorageBrowseKind::Special,
        },
        name: row.name.as_str().into(),
        detail: row.detail.as_str().into(),
        size: row.size.as_str().into(),
        share: row.share,
        can_open: row.can_open,
        selected: row.selected,
        label: row.label.as_str().into(),
    }
}

/// The actions bar: one set of properties for whichever page shows.
fn set_bar(bridge: &StorageBridge<'_>, bar: &Bar) {
    bridge.set_bar_selected(bar.selected);
    bridge.set_bar_empty(bar.empty.as_str().into());
    bridge.set_bar_name(bar.name.as_str().into());
    bridge.set_bar_path(bar.path.as_str().into());
    bridge.set_bar_facts(bar.facts.as_str().into());
    bridge.set_bar_note(bar.note.as_str().into());
    bridge.set_bar_can_copy(bar.can_copy);
    bridge.set_bar_copy_text(bar.copy_text.as_str().into());
}

/// The tabs and the Largest files page.
fn fill_largest(
    bridge: &StorageBridge<'_>,
    lists: &Lists,
    view: &StorageView,
    before: Option<&StorageView>,
) {
    bridge.set_tabs(view.tabs);
    bridge.set_tab(i32::try_from(view.tab).unwrap_or(0));
    bridge.set_largest_page(view.largest.is_some());
    let Some(largest) = &view.largest else {
        return;
    };
    let old: Option<&LargestView> = before.and_then(|old| old.largest.as_ref());
    bridge.set_largest_filters(largest.filters);
    // New models when the words change: the chips are broken into lines by a pure callback that reads them.
    if old.is_none_or(|old| old.types != largest.types) {
        bridge.set_largest_types(strings(&largest.types));
    }
    if old.is_none_or(|old| old.ages != largest.ages) {
        bridge.set_largest_ages(strings(&largest.ages));
    }
    bridge.set_largest_type(i32::try_from(largest.type_current).unwrap_or(0));
    bridge.set_largest_age(i32::try_from(largest.age_current).unwrap_or(0));
    bridge.set_largest_summary(largest.summary.as_str().into());
    bridge.set_largest_scan_note(largest.scan_note.as_str().into());
    bridge.set_largest_cut_note(largest.cut_note.as_str().into());
    bridge.set_has_largest_card(largest.card.is_some());
    if let Some(card) = &largest.card {
        bridge.set_largest_card(StorageLargestCardData {
            title: card.title.as_str().into(),
            body: strings(&card.body),
            button: card.button.clone().unwrap_or_default().as_str().into(),
            scan: card.scan,
        });
    }
    sync(
        &lists.largest_rows,
        largest.rows.iter().map(row_data).collect(),
    );
    set_bar(bridge, &largest.bar);
    // The page is moved only when the model moved it (a key), or when it first shows.
    if old.is_none_or(|old| old.scroll_serial != largest.scroll_serial) {
        bridge.set_largest_content_y(offset_to_content_y(largest.scroll));
    }
}

fn colour_data(colour: Colour) -> StorageColour {
    match colour {
        Colour::Indigo => StorageColour::Indigo,
        Colour::Teal => StorageColour::Teal,
        Colour::Plum => StorageColour::Plum,
        Colour::NotCounted => StorageColour::NotCounted,
        Colour::Kept => StorageColour::Kept,
        Colour::Available => StorageColour::Available,
        Colour::CountedSoFar => StorageColour::CountedSoFar,
        Colour::StillLooking => StorageColour::StillLooking,
    }
}

fn strings(items: &[String]) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.iter().map(|item| item.as_str().into()).collect();
    ModelRc::new(VecModel::from(items))
}

/// Makes `model` hold `new`, row by row where the count is the same, so that a repaint does not rebuild the rows and
/// lose the keyboard focus.
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, new: Vec<T>) {
    if model.row_count() == new.len() {
        for (row, value) in new.into_iter().enumerate() {
            if model.row_data(row).as_ref() != Some(&value) {
                model.set_row_data(row, value);
            }
        }
    } else {
        model.set_vec(new);
    }
}

fn card_data(card: &Card) -> StorageCardData {
    let button = |button: &Option<(Press, String)>| {
        button.as_ref().map_or(
            (StoragePress::None, SharedString::default()),
            |(press, text)| (press_data(*press), text.as_str().into()),
        )
    };
    let (primary, primary_text) = button(&card.primary);
    let (secondary, secondary_text) = button(&card.secondary);
    let (link, link_text) = button(&card.link);
    StorageCardData {
        title: card.title.as_str().into(),
        body: strings(&card.body),
        primary,
        primary_text,
        secondary,
        secondary_text,
        link,
        link_text,
    }
}

/// Copies `view` into the bridge, only what changed since `before`.
pub fn fill(
    bridge: &StorageBridge<'_>,
    lists: &Lists,
    view: &StorageView,
    before: Option<&StorageView>,
) {
    let changed = |field: &dyn Fn(&StorageView) -> bool| before.is_none_or(field);
    bridge.set_loading(view.loading);
    fill_trash(bridge, lists, view, before);
    fill_largest(bridge, lists, view, before);
    sync(
        &lists.drives,
        view.drives
            .iter()
            .map(|drive| StorageDriveData {
                name: drive.name.as_str().into(),
                detail: drive.detail.as_str().into(),
                selected: drive.selected,
                usb: drive.usb,
                label: drive.label.as_str().into(),
            })
            .collect(),
    );
    let panel = view.panel.clone().unwrap_or_default();
    bridge.set_has_panel(view.panel.is_some());
    bridge.set_available(panel.available.as_str().into());
    bridge.set_of_total(panel.of_total.as_str().into());
    let (press, text, enabled) = panel.button.clone().map_or(
        (StoragePress::None, String::new(), true),
        |(press, text, on)| (press_data(press), text, on),
    );
    bridge.set_button(press);
    bridge.set_button_text(text.as_str().into());
    bridge.set_button_enabled(enabled);
    bridge.set_notice(panel.notice.as_str().into());
    // Always a new model: see the note at the top of this file.
    let parts = |view: &StorageView| -> Vec<StoragePartData> {
        view.panel
            .as_ref()
            .map(|panel| &panel.bar.parts)
            .into_iter()
            .flatten()
            .map(|part| StoragePartData {
                colour: colour_data(part.colour),
                bytes: part.bytes as f32,
            })
            .collect()
    };
    if before.is_none_or(|old| parts(old) != parts(view)) {
        bridge.set_parts(ModelRc::new(VecModel::from(parts(view))));
    }
    sync(
        &lists.legend,
        panel
            .bar
            .legend
            .iter()
            .map(|item| StorageLegendData {
                colour: colour_data(item.colour),
                name: item.name.as_str().into(),
                size: item.size.as_str().into(),
            })
            .collect(),
    );
    bridge.set_bar_words(panel.bar.words.as_str().into());
    bridge.set_progress(panel.progress.as_str().into());
    bridge.set_scan_notes(strings(&panel.scan_notes));
    bridge.set_note(panel.note.as_str().into());
    sync(
        &lists.rows,
        view.rows
            .iter()
            .map(|row| {
                let (button, button_text) = row.button.as_ref().map_or(
                    (StoragePress::None, SharedString::default()),
                    |(press, text)| (press_data(*press), text.as_str().into()),
                );
                StorageRowData {
                    colour: colour_data(row.colour),
                    size: row.size.as_str().into(),
                    title: row.title.as_str().into(),
                    detail: row.detail.as_str().into(),
                    button,
                    button_text,
                }
            })
            .collect(),
    );
    // Cards and the overlay hold buttons: they are replaced only when they differ, to keep the focus.
    if changed(&|old| old.cards != view.cards) {
        let cards: Vec<StorageCardData> = view.cards.iter().map(card_data).collect();
        bridge.set_cards(ModelRc::new(VecModel::from(cards)));
    }
    if changed(&|old| old.overlay != view.overlay) {
        bridge.set_has_overlay(view.overlay.is_some());
        bridge.set_overlay(view.overlay.as_ref().map(card_data).unwrap_or_default());
    }
    bridge.set_technical_link(view.technical_link.as_str().into());
    bridge.set_technical(strings(&view.technical));
    fill_browse(bridge, lists, view, before);
}
