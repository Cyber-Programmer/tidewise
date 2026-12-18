//! Glue between the Storage screen and the tested code (WBS 9.2a). It decides nothing about wording or state:
//! `StorageModel` holds the state and `storage_view` words it. This file reads the machine on worker threads, starts
//! and stops the drive scans, watches the mounts while the screen shows, and copies the model's view into Slint.
//!
//! - **Lists** are read on a worker thread (`/proc/self/mountinfo`, `statvfs`, sysfs and udev, 2 s in all), and a
//!   result comes back through a mailbox and `invoke_from_event_loop`, as in `clean_window`.
//! - **Scans** run on the scanner's own thread (`start_drive_scan`). One 250 ms timer, which runs only while a scan
//!   runs, reads their progress and results and never waits for one: at most 4 screen updates a second.
//! - **The mounts** are looked at every 2 s only while Storage is the screen that shows and the window is not
//!   minimized; the model reads the list again only when the text changed.
//! - **Closing the app** asks every scan to stop. Nothing is waited for: a stuck drive must not hold up closing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::env::var_os;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use tidewise_app::storage_list::{Looks, read_drives};
use tidewise_app::storage_model::{Listed, ListedDrive, StorageModel, Work, mounting_of};
use tidewise_app::storage_view::{Card, Colour, Press, StorageView};
use tidewise_core::disk_scan::Limits;
use tidewise_core::drive_check::{Machine, RealMachine};
use tidewise_core::drive_scan::{
    DriveScan, DriveScanRequest, known_folders, main_point, resolve_home, start_drive_scan,
};
use tidewise_core::drives::{device_behind, plan_drives, system_look};
use tidewise_core::mountinfo::{MountDetails, parse_mount_details, reachable};
use tidewise_core::scan_plan::plan_scan;
use tidewise_core::trash::LOOK_LIMIT;

use crate::{
    MainWindow, NavBridge, Screen as NavScreen, StorageBridge, StorageCardData, StorageColour,
    StorageDriveData, StorageLegendData, StoragePartData, StoragePress, StorageRowData,
};

/// What a list worker has to say: the list's number, the list, and the mountinfo it was made from.
type Message = (u64, Listed, Vec<u8>);

/// The screen reads progress this often while a scan runs.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
/// The mounts are looked at this often while the screen shows.
const MOUNTS_EVERY: Duration = Duration::from_secs(2);

struct Running {
    scan: DriveScan,
    started: Instant,
}

#[derive(Default)]
struct Lists {
    drives: Rc<VecModel<StorageDriveData>>,
    parts: Rc<VecModel<StoragePartData>>,
    legend: Rc<VecModel<StorageLegendData>>,
    rows: Rc<VecModel<StorageRowData>>,
}

struct State {
    window: slint::Weak<MainWindow>,
    model: StorageModel,
    mailbox: (mpsc::Sender<Message>, mpsc::Receiver<Message>),
    running: HashMap<u64, Running>,
    looks: Arc<Looks>,
    progress_timer: Timer,
    mounts_timer: Timer,
    /// Storage is the screen that shows.
    visible: bool,
    /// What the window shows now.
    shown: Option<StorageView>,
    lists: Lists,
}

/// Storage, as the rest of the app sees it.
#[derive(Clone)]
pub struct Storage {
    state: Rc<RefCell<State>>,
}

impl Storage {
    /// Asks every scan to stop (the app is closing). Nothing is waited for.
    pub fn stop_all(&self) {
        for run in self.state.borrow().running.values() {
            run.scan.stop();
        }
    }
}

/// Connects the window to the model.
pub fn start(window: &MainWindow) -> Storage {
    let state = Rc::new(RefCell::new(State {
        window: window.as_weak(),
        model: StorageModel::new(),
        mailbox: mpsc::channel(),
        running: HashMap::new(),
        looks: Looks::new(),
        progress_timer: Timer::default(),
        mounts_timer: Timer::default(),
        visible: false,
        shown: None,
        lists: Lists::default(),
    }));

    let bridge = window.global::<StorageBridge>();
    {
        let lists = &state.borrow().lists;
        bridge.set_drives(ModelRc::from(lists.drives.clone()));
        bridge.set_parts(ModelRc::from(lists.parts.clone()));
        bridge.set_legend(ModelRc::from(lists.legend.clone()));
        bridge.set_rows(ModelRc::from(lists.rows.clone()));
    }
    bridge.on_bar_widths(|parts, width| {
        let bytes: Vec<u64> = (0..parts.row_count())
            .filter_map(|index| parts.row_data(index))
            .map(|part| part.bytes as u64)
            .collect();
        let widths = tidewise_app::storage_view::bar_widths(&bytes, width.max(0.0) as u32);
        ModelRc::new(VecModel::from(
            widths
                .into_iter()
                .map(|width| width as f32)
                .collect::<Vec<f32>>(),
        ))
    });

    let handle = state.clone();
    bridge.on_opened(move || {
        // Deferred: the screen is still being built when it says it was opened.
        let handle = handle.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            let work = handle.borrow_mut().model.opened();
            act(&handle, work);
        });
    });
    let handle = state.clone();
    bridge.on_visible(move |shown| set_visible(&handle, shown));
    let handle = state.clone();
    bridge.on_select(move |index| {
        let work = handle
            .borrow_mut()
            .model
            .select(usize::try_from(index).unwrap_or(usize::MAX));
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_press(move |press| {
        if let Some(press) = press_of(press) {
            let work = handle.borrow_mut().model.press(press);
            act(&handle, work);
        }
    });
    let handle = state.clone();
    bridge.on_news(move || news(&handle));

    repaint(&state);
    Storage { state }
}

fn press_of(press: StoragePress) -> Option<Press> {
    Some(match press {
        StoragePress::None => return None,
        StoragePress::ScanAgain => Press::ScanAgain,
        StoragePress::Stop => Press::Stop,
        StoragePress::OpenCleanUp => Press::OpenCleanUp,
        StoragePress::Why => Press::Why,
        StoragePress::Close => Press::Close,
        StoragePress::ShowSystemDisk => Press::ShowSystemDisk,
        StoragePress::Technical => Press::Technical,
        StoragePress::DontSee => Press::DontSee,
    })
}

fn press_data(press: Press) -> StoragePress {
    match press {
        Press::ScanAgain => StoragePress::ScanAgain,
        Press::Stop => StoragePress::Stop,
        Press::OpenCleanUp => StoragePress::OpenCleanUp,
        Press::Why => StoragePress::Why,
        Press::Close => StoragePress::Close,
        Press::ShowSystemDisk => StoragePress::ShowSystemDisk,
        Press::Technical => StoragePress::Technical,
        Press::DontSee => StoragePress::DontSee,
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

/// Does what the model asked for, then paints.
fn act(state: &Rc<RefCell<State>>, work: Vec<Work>) {
    for work in work {
        match work {
            Work::List { number, skip } => spawn_list(state, number, skip),
            Work::Scan { number, drive } => start_scan(state, number, &drive),
            Work::Stop { number } => {
                if let Some(run) = state.borrow().running.get(&number) {
                    run.scan.stop();
                }
            }
            Work::OpenCleanUp => {
                let window = state.borrow().window.upgrade();
                if let Some(window) = window {
                    window.global::<NavBridge>().set_current(NavScreen::Clean);
                }
            }
        }
    }
    ensure_progress_timer(state);
    repaint(state);
}

fn mountinfo() -> Vec<u8> {
    fs::read("/proc/self/mountinfo").unwrap_or_default()
}

/// The deepest mount that holds a path.
fn holder<'a>(table: &'a [MountDetails], path: &Path) -> Option<&'a MountDetails> {
    table
        .iter()
        .filter(|mount| path.starts_with(&mount.mount.point))
        .max_by_key(|mount| mount.mount.point.as_os_str().len())
}

/// Reads the drives as the person: the mounts, a look at each drive, and the mounting each result will belong to.
fn read_list(looks: &Arc<Looks>, skip: &[tidewise_core::drives::DriveKey]) -> (Listed, Vec<u8>) {
    let text = mountinfo();
    let table = reachable(parse_mount_details(&text));
    let home = resolve_home(var_os("HOME").as_deref());
    let listing = plan_drives(table.clone(), &device_behind, home.as_deref());
    let look = system_look("/sys".into(), "/run/udev/data".into());
    let listing = read_drives(listing, skip, looks, looks.guarded(look), LOOK_LIMIT);
    let machine = RealMachine { sys: "/sys".into() };
    let home_mount = home
        .as_deref()
        .and_then(|home| holder(&table, home))
        .map(|found| found.mount.point.clone());
    let drives = listing
        .drives
        .into_iter()
        .filter_map(|drive| {
            let plan = plan_scan(&drive, &table, home.as_deref());
            let point = main_point(drive.role, &plan.scans, home_mount.as_deref())?;
            let main = plan
                .scans
                .iter()
                .map(|planned| &planned.mount)
                .find(|mount| mount.mount.point == point)
                .or(drive.mounts.first())?;
            let unique = machine.mount_ids(point).and_then(|(_, unique)| unique);
            let mounting = mounting_of(&drive, main, unique);
            Some(ListedDrive { drive, mounting })
        })
        .collect();
    (
        Listed {
            drives,
            left_out: listing.left_out,
        },
        text,
    )
}

fn spawn_list(state: &Rc<RefCell<State>>, number: u64, skip: Vec<tidewise_core::drives::DriveKey>) {
    let (sender, window, looks) = {
        let state = state.borrow();
        (
            state.mailbox.0.clone(),
            state.window.clone(),
            Arc::clone(&state.looks),
        )
    };
    // If no thread can be made the list is never answered: the screen keeps saying "Looking for drives" and the next
    // change of the mounts, or Scan again, tries once more.
    let _started = std::thread::Builder::new()
        .name("storage-list".to_string())
        .spawn(move || {
            let (listed, text) = read_list(&looks, &skip);
            let _ = sender.send((number, listed, text));
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = window.upgrade() {
                    window.global::<StorageBridge>().invoke_news();
                }
            });
        });
}

/// Hands every answer in the mailbox to the model, then paints once.
fn news(state: &Rc<RefCell<State>>) {
    let answers: Vec<Message> = state.borrow().mailbox.1.try_iter().collect();
    for (number, listed, text) in answers {
        let work = state.borrow_mut().model.listed(number, listed, text);
        act(state, work);
    }
}

fn start_scan(state: &Rc<RefCell<State>>, number: u64, drive: &ListedDrive) {
    let text = mountinfo();
    let table = reachable(parse_mount_details(&text));
    let home = resolve_home(var_os("HOME").as_deref());
    let plan = plan_scan(&drive.drive, &table, home.as_deref());
    let known = home
        .as_deref()
        .map(|home| known_folders(home, var_os("XDG_DATA_HOME").as_deref()))
        .unwrap_or_default();
    let request = DriveScanRequest {
        drive: drive.drive.clone(),
        plan,
        table,
        known,
        limits: Limits::default(),
        progress_every: 4_096,
        machine: Arc::new(RealMachine { sys: "/sys".into() }),
    };
    let scan = start_drive_scan(request, Arc::new(AtomicBool::new(false)));
    state.borrow_mut().running.insert(
        number,
        Running {
            scan,
            started: Instant::now(),
        },
    );
}

/// The 250 ms timer runs only while a scan runs.
fn ensure_progress_timer(state: &Rc<RefCell<State>>) {
    let inner = state.borrow_mut();
    if inner.running.is_empty() {
        inner.progress_timer.stop();
    } else if !inner.progress_timer.running() {
        let weak = Rc::downgrade(state);
        inner
            .progress_timer
            .start(TimerMode::Repeated, PROGRESS_EVERY, move || {
                if let Some(state) = weak.upgrade() {
                    tick(&state);
                }
            });
    }
}

/// Reads every running scan's progress and result. Never waits.
fn tick(state: &Rc<RefCell<State>>) {
    let mut work = Vec::new();
    {
        let mut inner = state.borrow_mut();
        let State { model, running, .. } = &mut *inner;
        let mut finished = Vec::new();
        for (number, run) in running.iter_mut() {
            model.progress(
                *number,
                run.scan.progress(),
                run.started.elapsed().as_secs(),
            );
            if let Some(result) = run.scan.try_finish() {
                finished.push((*number, result));
            }
        }
        for (number, result) in finished {
            running.remove(&number);
            work.extend(model.finished(number, result));
        }
    }
    act(state, work);
}

/// Storage is the screen that shows, or is not: the mounts are looked at only while it shows.
fn set_visible(state: &Rc<RefCell<State>>, shown: bool) {
    state.borrow_mut().visible = shown;
    if shown {
        let weak = Rc::downgrade(state);
        state
            .borrow()
            .mounts_timer
            .start(TimerMode::Repeated, MOUNTS_EVERY, move || {
                if let Some(state) = weak.upgrade() {
                    look_at_mounts(&state);
                }
            });
        repaint(state);
    } else {
        state.borrow().mounts_timer.stop();
    }
}

fn look_at_mounts(state: &Rc<RefCell<State>>) {
    let hidden = state
        .borrow()
        .window
        .upgrade()
        .is_none_or(|window| window.window().is_minimized());
    if hidden {
        return;
    }
    let work = state.borrow_mut().model.mounts_changed(&mountinfo());
    if !work.is_empty() {
        act(state, work);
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

/// Copies the model's view into the Slint window, only what changed.
fn repaint(state: &Rc<RefCell<State>>) {
    let mut inner = state.borrow_mut();
    let Some(window) = inner.window.upgrade() else {
        return;
    };
    let view = inner.model.view();
    if inner.shown.as_ref() == Some(&view) {
        return;
    }
    let bridge = window.global::<StorageBridge>();
    let before = inner.shown.take();
    let changed = |field: &dyn Fn(&StorageView) -> bool| before.as_ref().is_none_or(field);
    bridge.set_loading(view.loading);
    sync(
        &inner.lists.drives,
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
    sync(
        &inner.lists.parts,
        panel
            .bar
            .parts
            .iter()
            .map(|part| StoragePartData {
                colour: colour_data(part.colour),
                bytes: part.bytes as f32,
            })
            .collect(),
    );
    sync(
        &inner.lists.legend,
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
        &inner.lists.rows,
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
    inner.shown = Some(view);
}
