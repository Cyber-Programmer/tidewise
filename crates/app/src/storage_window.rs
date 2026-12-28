//! Glue between the Storage screen and the tested code (WBS 9.2a). It decides nothing about wording or state:
//! `StorageModel` holds the state and `storage_view` words it. This file reads the machine on worker threads, starts
//! and stops the drive scans, watches the mounts while the screen shows, and copies the model's view into Slint.
//!
//! - **Lists** are read on a worker thread (`/proc/self/mountinfo`, `statvfs`, sysfs and udev, 2 s in all), and a
//!   result comes back through a mailbox and `invoke_from_event_loop`, as in `clean_window`.
//! - **Scans** run on the scanner's own thread (`start_drive_scan`). One 250 ms timer, which runs only while a scan
//!   runs, reads their progress and results and never waits for one: at most 4 screen updates a second.
//! - **Folders** (WBS 9.2b) are read by `start_folder_read` on its own thread. Its events wait in the reader; the thread
//!   wakes the UI with `invoke_from_event_loop`, and `news` hands them to the model. No timer is used for them, and
//!   closing the app asks every read to stop too.
//! - **The mounts** are looked at every 2 s only while Storage is the screen that shows and the window is not
//!   minimized; the model reads the list again only when the text changed.
//! - **A scan that was left** ("Stop waiting", or its drive went) is kept apart until its thread ends, which the same
//!   timer asks about with `is_finished`. This thread never joins a thread that may be stuck, and starting a scan looks
//!   at nothing on a drive here: even the home folder is resolved on the scan's thread.
//! - **Closing the app** asks every scan to stop. Nothing is waited for: a stuck drive must not hold up closing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::env::var_os;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

use slint::{ComponentHandle, Timer, TimerMode};
use tidewise_app::storage_browse::ReadAsk;
use tidewise_app::storage_list::{Looks, read_drives};
use tidewise_app::storage_model::{Listed, ListedDrive, StorageModel, Work, mounting_of};
use tidewise_app::storage_trash::TrashPress;
use tidewise_app::storage_view::{Press, StorageView};
use tidewise_core::disk_scan::Limits;
use tidewise_core::drive_check::{Machine, RealMachine};
use tidewise_core::drive_scan::{
    DriveScan, DriveScanRequest, known_folders, main_point, resolve_home, start_drive_scan_with,
};
use tidewise_core::drives::{device_behind, plan_drives, system_look};
use tidewise_core::folder_read::ReadEvent;
use tidewise_core::folder_read::{FolderRead, ReadRequest, start_folder_read};
use tidewise_core::mountinfo::{MountDetails, parse_mount_details, reachable};
use tidewise_core::scan_plan::plan_scan;
use tidewise_core::trash::LOOK_LIMIT;

use tidewise_app::list_scroll::content_y_to_offset;
use tidewise_app::open_folder::{Busctl, OpenFolder, Outcome, is_a_folder, open_once};
use tidewise_app::storage_browse::{BrowseKey, BrowsePress};

mod trash;

use crate::storage_fill::{self, Lists};
use crate::{
    DropdownPlace, MainWindow, NavBridge, Screen as NavScreen, StorageBridge, StorageBrowseKey,
    StorageBrowsePress, StoragePress, StorageTrashPress,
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

struct State {
    window: slint::Weak<MainWindow>,
    model: StorageModel,
    mailbox: (mpsc::Sender<Message>, mpsc::Receiver<Message>),
    running: HashMap<u64, Running>,
    /// Scans nobody waits for any more, until their threads end.
    abandoned: HashMap<u64, DriveScan>,
    /// The folder reads that have not ended, by number.
    reads: HashMap<u64, FolderRead>,
    looks: Arc<Looks>,
    progress_timer: Timer,
    mounts_timer: Timer,
    /// Storage is the screen that shows.
    visible: bool,
    /// What the window shows now.
    shown: Option<StorageView>,
    lists: Lists,
    /// Open folder: the button's state, the clock it is given, the answer of the request that runs (or of one given up
    /// on that has not ended), and the timer that watches for them while one does.
    open: OpenFolder,
    open_clock: Instant,
    open_answer: Option<mpsc::Receiver<Outcome>>,
    open_timer: Timer,
    /// Move to Trash: the checks and moves that run, and what a passed check holds.
    trash: trash::TrashRun,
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
        for scan in self.state.borrow().abandoned.values() {
            scan.stop();
        }
        for read in self.state.borrow().reads.values() {
            read.stop();
        }
        self.state.borrow().trash.stop_all();
    }

    /// The close dialog opened: an open question closes (a running move and a result card stay).
    pub fn close_dialog_opened(&self) {
        let work = self.state.borrow_mut().model.trash_close_dialog();
        act(&self.state, work);
    }

    /// Who to tell when an item went to the Trash here: what Clean up read is old.
    pub fn set_moved(&self, moved: Rc<dyn Fn()>) {
        self.state.borrow_mut().trash.set_moved(moved);
    }
}

/// Connects the window to the model.
pub fn start(window: &MainWindow) -> Storage {
    let state = Rc::new(RefCell::new(State {
        window: window.as_weak(),
        model: StorageModel::new().with_session(trash::session()),
        mailbox: mpsc::channel(),
        running: HashMap::new(),
        abandoned: HashMap::new(),
        reads: HashMap::new(),
        looks: Looks::new(),
        progress_timer: Timer::default(),
        mounts_timer: Timer::default(),
        visible: false,
        shown: None,
        lists: Lists::default(),
        open: OpenFolder::default(),
        open_clock: Instant::now(),
        open_answer: None,
        open_timer: Timer::default(),
        trash: trash::TrashRun::new(),
    }));

    let bridge = window.global::<StorageBridge>();
    storage_fill::install(&bridge, &state.borrow().lists);
    storage_fill::install_dropdown(&window.global::<DropdownPlace>());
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
    let handle = state.clone();
    bridge.on_browse_click(move |index| {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        handle.borrow_mut().model.browse_click(index);
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_browse_double(move |index| {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let work = handle.borrow_mut().model.browse_double(index);
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_browse_open(move |index| {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let work = handle.borrow_mut().model.browse_open(index);
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_browse_key(move |key| {
        let work = handle.borrow_mut().model.browse_key(key_of(key));
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_browse_press(move |press| {
        let work = handle
            .borrow_mut()
            .model
            .browse_press(browse_press_of(press));
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_browse_crumb(move |depth| {
        let depth = usize::try_from(depth).unwrap_or(usize::MAX);
        let work = handle.borrow_mut().model.browse_crumb(depth);
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_browse_scrolled(move || scrolled(&handle));
    let handle = state.clone();
    bridge.on_choose_tab(move |index| {
        handle
            .borrow_mut()
            .model
            .choose_tab(usize::try_from(index).unwrap_or(0));
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_largest_type_chosen(move |index| {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        handle.borrow_mut().model.largest_type(index);
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_largest_age_chosen(move |index| {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        handle.borrow_mut().model.largest_age(index);
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_largest_clear(move || {
        handle.borrow_mut().model.largest_clear();
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_largest_click(move |index| {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        handle.borrow_mut().model.largest_click(index);
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_largest_key(move |key| {
        handle.borrow_mut().model.largest_key(key_of(key));
        repaint(&handle);
    });
    let handle = state.clone();
    bridge.on_open_folder(move || open_pressed(&handle));
    let handle = state.clone();
    bridge.on_trash_pressed(move |press| {
        let (press, now) = (trash_press_of(press), handle.borrow().trash.now());
        let work = handle.borrow_mut().model.trash_press(press, now);
        act(&handle, work);
    });
    let handle = state.clone();
    bridge.on_largest_scrolled(move || largest_scrolled(&handle));

    repaint(&state);
    Storage { state }
}

fn trash_press_of(press: StorageTrashPress) -> TrashPress {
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

/// The button of the screen, as the model knows it.
fn browse_press_of(press: StorageBrowsePress) -> BrowsePress {
    match press {
        StorageBrowsePress::Back => BrowsePress::Back,
        StorageBrowsePress::Stop => BrowsePress::Stop,
        StorageBrowsePress::ReadAgain => BrowsePress::ReadAgain,
    }
}

fn key_of(key: StorageBrowseKey) -> BrowseKey {
    match key {
        StorageBrowseKey::Up => BrowseKey::Up,
        StorageBrowseKey::Down => BrowseKey::Down,
        StorageBrowseKey::PageUp => BrowseKey::PageUp,
        StorageBrowseKey::PageDown => BrowseKey::PageDown,
        StorageBrowseKey::Home => BrowseKey::Home,
        StorageBrowseKey::End => BrowseKey::End,
        StorageBrowseKey::Open => BrowseKey::Open,
        StorageBrowseKey::Back => BrowseKey::Back,
    }
}

/// The person scrolled the list, or its height changed. The model learns where it is; nothing is repainted, because
/// nothing the person sees changes.
fn scrolled(state: &Rc<RefCell<State>>) {
    let window = state.borrow().window.upgrade();
    let Some(window) = window else {
        return;
    };
    let bridge = window.global::<StorageBridge>();
    let (y, height) = (
        bridge.get_browse_content_y(),
        bridge.get_browse_visible_height(),
    );
    let mut inner = state.borrow_mut();
    inner.model.browse_resized(height);
    inner.model.browse_scrolled(content_y_to_offset(y));
}

/// Open folder was pressed: one request at a time, on a thread of its own.
fn open_pressed(state: &Rc<RefCell<State>>) {
    let Some(target) = state.borrow().model.open_target() else {
        return;
    };
    let start = {
        let mut inner = state.borrow_mut();
        let now = inner.open_clock.elapsed();
        inner.open.press(now, target)
    };
    if let Some(target) = start {
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("open-folder".to_string())
            .spawn(move || {
                let outcome = open_once(&target, &Busctl, &is_a_folder);
                let _ = sender.send(outcome);
            });
        let mut inner = state.borrow_mut();
        match spawned {
            Ok(_) => inner.open_answer = Some(receiver),
            Err(_) => inner.open.answered(Outcome::Failed),
        }
    }
    ensure_open_timer(state);
    paint_open(state);
}

/// Every 250 ms while a request runs, or one that was given up on has not ended.
const OPEN_EVERY: Duration = Duration::from_millis(250);

fn ensure_open_timer(state: &Rc<RefCell<State>>) {
    let inner = state.borrow();
    if !inner.open.waiting() {
        inner.open_timer.stop();
    } else if !inner.open_timer.running() {
        let weak = Rc::downgrade(state);
        inner
            .open_timer
            .start(TimerMode::Repeated, OPEN_EVERY, move || {
                if let Some(state) = weak.upgrade() {
                    open_tick(&state);
                }
            });
    }
}

fn open_tick(state: &Rc<RefCell<State>>) {
    {
        let mut inner = state.borrow_mut();
        let now = inner.open_clock.elapsed();
        inner.open.tick(now);
        let answer = inner.open_answer.as_ref().map(mpsc::Receiver::try_recv);
        match answer {
            Some(Ok(outcome)) => {
                inner.open_answer = None;
                inner.open.answered(outcome);
            }
            // The thread ended without an answer.
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                inner.open_answer = None;
                inner.open.answered(Outcome::Failed);
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => {}
        }
    }
    ensure_open_timer(state);
    paint_open(state);
}

/// The button and what the bar says about the last press.
fn paint_open(state: &Rc<RefCell<State>>) {
    let inner = state.borrow();
    let Some(window) = inner.window.upgrade() else {
        return;
    };
    let bridge = window.global::<StorageBridge>();
    bridge.set_bar_opening(inner.open.opening());
    bridge.set_bar_open_message(inner.open.message().into());
}

/// The person scrolled the Largest files page, or its size changed. As for browsing, nothing is repainted.
fn largest_scrolled(state: &Rc<RefCell<State>>) {
    let window = state.borrow().window.upgrade();
    let Some(window) = window else {
        return;
    };
    let bridge = window.global::<StorageBridge>();
    let (y, height) = (
        bridge.get_largest_content_y(),
        bridge.get_largest_visible_height(),
    );
    state
        .borrow_mut()
        .model
        .largest_scrolled(content_y_to_offset(y), height);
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
        StoragePress::BrowseHome => Press::BrowseHome,
        StoragePress::BrowseRoot => Press::BrowseRoot,
        StoragePress::BrowseTop => Press::BrowseTop,
    })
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
            Work::Abandon { number } => {
                let mut inner = state.borrow_mut();
                if let Some(run) = inner.running.remove(&number) {
                    run.scan.stop();
                    inner.abandoned.insert(number, run.scan);
                }
            }
            Work::Read { number, ask } => start_read(state, number, *ask),
            Work::StopRead { number } => {
                if let Some(read) = state.borrow().reads.get(&number) {
                    read.stop();
                }
            }
            work @ (Work::TrashCheck { .. }
            | Work::TrashMove { .. }
            | Work::TrashStop { .. }
            | Work::TrashDrop { .. }
            | Work::TrashMainFolders { .. }
            | Work::TrashMoved) => trash::run(state, work),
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
            home,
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

/// Hands every answer in the mailbox, and every folder read's events, to the model, then paints once.
fn news(state: &Rc<RefCell<State>>) {
    let answers: Vec<Message> = state.borrow().mailbox.1.try_iter().collect();
    for (number, listed, text) in answers {
        let work = state.borrow_mut().model.listed(number, listed, text);
        act(state, work);
    }
    let folders = state.borrow().trash.folders_read();
    for (number, text) in folders {
        state.borrow_mut().model.main_folders_read(number, text);
    }
    let mut work = Vec::new();
    {
        let mut inner = state.borrow_mut();
        let State { model, reads, .. } = &mut *inner;
        let mut ended = Vec::new();
        for (number, read) in reads.iter() {
            for event in read.events() {
                if matches!(event, ReadEvent::Ended(_)) {
                    ended.push(*number);
                }
                work.extend(model.read_event(*number, event));
            }
        }
        // An ended read has closed every handle; it is let go (its thread is already finished).
        for number in ended {
            reads.remove(&number);
        }
    }
    act(state, work);
}

/// Starts reading a folder on its own thread. The thread wakes the screen whenever it has something to say.
fn start_read(state: &Rc<RefCell<State>>, number: u64, ask: ReadAsk) {
    let window = state.borrow().window.clone();
    let wake: Box<dyn Fn() + Send> = Box::new(move || {
        let window = window.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = window.upgrade() {
                window.global::<StorageBridge>().invoke_news();
            }
        });
    });
    let table = reachable(parse_mount_details(&mountinfo()));
    let request = ReadRequest {
        drive: ask.drive,
        folder: ask.folder,
        table,
        drives: ask.drives,
        same: ask.same,
        skips: ask.skips,
        left_out: ask.left_out,
        known: ask.known,
        mount_sizes: ask.mount_sizes,
        machine: Arc::new(RealMachine { sys: "/sys".into() }),
        pin: ask.pin.0,
    };
    let read = start_folder_read(request, Arc::new(AtomicBool::new(false)), wake);
    state.borrow_mut().reads.insert(number, read);
}

fn start_scan(state: &Rc<RefCell<State>>, number: u64, drive: &ListedDrive) {
    let drive = drive.drive.clone();
    // On the scan's thread: resolving the home folder looks at the file system, which may not answer.
    let request = Box::new(move || {
        let table = reachable(parse_mount_details(&mountinfo()));
        let home = resolve_home(var_os("HOME").as_deref());
        let plan = plan_scan(&drive, &table, home.as_deref());
        let known = home
            .as_deref()
            .map(|home| known_folders(home, var_os("XDG_DATA_HOME").as_deref()))
            .unwrap_or_default();
        DriveScanRequest {
            drive,
            plan,
            table,
            known,
            limits: Limits::default(),
            progress_every: 4_096,
            machine: Arc::new(RealMachine { sys: "/sys".into() }),
            now: SystemTime::now(),
            uid: tidewise_app::job_look::this_user().unwrap_or(0),
        }
    });
    let scan = start_drive_scan_with(request, Arc::new(AtomicBool::new(false)));
    state.borrow_mut().running.insert(
        number,
        Running {
            scan,
            started: Instant::now(),
        },
    );
}

/// The 250 ms timer runs only while a scan runs or an abandoned one has not ended.
fn ensure_progress_timer(state: &Rc<RefCell<State>>) {
    let inner = state.borrow_mut();
    if inner.running.is_empty() && inner.abandoned.is_empty() {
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
        let State {
            model,
            running,
            abandoned,
            ..
        } = &mut *inner;
        // Its result, if it ever has one, is dropped with it.
        abandoned.retain(|number, scan| {
            let ended = scan.is_finished();
            if ended {
                model.waiting_ended(*number);
            }
            !ended
        });
        let mut finished = Vec::new();
        for (number, run) in running.iter_mut() {
            model.progress(
                *number,
                run.scan.progress(),
                run.scan.beats(),
                run.started.elapsed(),
            );
            if let Some(result) = run.scan.try_finish() {
                finished.push((*number, result));
            }
        }
        for (number, result) in finished {
            running.remove(&number);
            // The time of day the scan ended, for "Folder sizes are from the scan at 15:40."
            let at = chrono::Local::now().format("%H:%M").to_string();
            work.extend(model.finished_at(number, result, at));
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
        // Leaving Storage stops a check and closes the question; a move is asked to stop, and waited for by nobody.
        let work = state.borrow_mut().model.trash_leave();
        act(state, work);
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

/// Copies the model's view into the Slint window, only what changed.
fn repaint(state: &Rc<RefCell<State>>) {
    // Before anything is drawn: a check for an item that is no longer selected is stopped, and a question for it closes.
    let work = state.borrow_mut().model.trash_settle();
    for work in work {
        trash::run(state, work);
    }
    let mut inner = state.borrow_mut();
    let Some(window) = inner.window.upgrade() else {
        return;
    };
    let view = inner.model.view();
    if inner.shown.as_ref() == Some(&view) {
        return;
    }
    let before = inner.shown.take();
    // Another item selected: what the bar said about opening the last one is not about this one.
    if before.as_ref().map(selected_item) != Some(selected_item(&view)) {
        inner.open.clear_message();
    }
    storage_fill::fill(
        &window.global::<StorageBridge>(),
        &inner.lists,
        &view,
        before.as_ref(),
    );
    // A question that is on screen now and was not before (or is another one): its 400 ms start again.
    let anew = before.as_ref().is_none_or(|old| {
        old.trash.card.as_ref().map(|card| &card.title)
            != view.trash.card.as_ref().map(|card| &card.title)
    });
    if anew && view.trash.card.is_some() {
        let now = inner.trash.now();
        inner.model.trash_shown(now);
    }
    inner.shown = Some(view);
    if let Some(window) = inner.window.upgrade() {
        let bridge = window.global::<StorageBridge>();
        bridge.set_bar_opening(inner.open.opening());
        bridge.set_bar_open_message(inner.open.message().into());
    }
}

/// The item the actions bar is about: its name and path, or nothing.
fn selected_item(view: &StorageView) -> Option<(&str, &str)> {
    let bar = view
        .browse
        .as_ref()
        .map(|browse| &browse.bar)
        .or_else(|| view.largest.as_ref().map(|largest| &largest.bar))?;
    bar.selected
        .then_some((bar.name.as_str(), bar.path.as_str()))
}
