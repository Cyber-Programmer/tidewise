//! Move to Trash on the Storage screen: the threads and the timer (WBS 9.6 stage B, decision 0023). It decides nothing:
//! the model and the flow hold the state and the words. This file starts the check and the move on the core's own tasks,
//! reads their heartbeats and answers every 100 ms while one runs, and never waits for one.
//!
//! - **Nothing that touches a disk runs here on the UI thread**: the home folder, the mount table and the request are
//!   made on the check's thread (`start_check_for`), the clock of the move on the move's thread, and `user-dirs.dirs`
//!   is read on a worker of its own.
//! - **The paths come from bytes** (`Item::id.path`), never from the text on screen.
//! - **What a check passed** (`Checked`) waits here under the number of its check, until the question is confirmed
//!   (it moves into the move), cancelled or left (`TrashDrop`). Only a `Ready` answer leaves one.
//! - **A task that is asked to stop, or given up on,** stays in the table until its thread has ended; the model is told
//!   then (its answer is dropped there, or the folder is read again after a move).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use chrono::{Datelike, Timelike};
use slint::{ComponentHandle, Timer, TimerMode};
use tidewise_app::job_look::this_user;
use tidewise_app::storage_model::{TrashPace, Work};
use tidewise_app::storage_trash::{CheckAnswer, Item};
use tidewise_app::storage_trash_words::Measured;
use tidewise_core::drive_check::RealMachine;
use tidewise_core::mountinfo::parse_mount_details;
use tidewise_core::trash_check::{Checked, Checking};
use tidewise_core::trash_move::{Outcome, start_move_with};
use tidewise_core::trash_start::{Surroundings, start_check_for};
use tidewise_core::trash_task::Task;
use tidewise_core::trashinfo::Deleted;

use super::{State, act};
use crate::StorageBridge;

/// How often the steps are looked at while one runs.
const EVERY: Duration = Duration::from_millis(100);
/// How often tasks that are only waited for are looked at.
const SLOW_EVERY: Duration = Duration::from_secs(1);
/// `user-dirs.dirs` is a few lines.
const MAX_USER_DIRS: u64 = 64 * 1024;

enum Job {
    Check(Task<Checking>),
    Move(Task<Outcome>),
}

impl Job {
    fn is_finished(&self) -> bool {
        match self {
            Self::Check(task) => task.is_finished(),
            Self::Move(task) => task.is_finished(),
        }
    }

    fn beats(&self) -> u64 {
        match self {
            Self::Check(task) => task.beats(),
            Self::Move(task) => task.beats(),
        }
    }

    fn stop(&self) {
        match self {
            Self::Check(task) => task.stop(),
            Self::Move(task) => task.stop(),
        }
    }
}

/// What `user-dirs.dirs` gave: `Ok(None)` is a missing file.
type UserDirs = (u64, Result<Option<Vec<u8>>, ()>);

pub(super) struct TrashRun {
    tasks: HashMap<u64, Job>,
    /// What each passed check holds, by the check's number.
    checked: HashMap<u64, Box<Checked>>,
    /// The time the model is given, from the start of the window.
    clock: Instant,
    timer: Timer,
    /// The pace the timer was started with.
    pace: TrashPace,
    session: Surroundings,
    folders: (mpsc::Sender<UserDirs>, mpsc::Receiver<UserDirs>),
    moved: Option<Rc<dyn Fn()>>,
}

impl TrashRun {
    pub(super) fn new() -> Self {
        Self {
            tasks: HashMap::new(),
            checked: HashMap::new(),
            clock: Instant::now(),
            timer: Timer::default(),
            pace: TrashPace::Idle,
            session: session(),
            folders: mpsc::channel(),
            moved: None,
        }
    }

    pub(super) fn session(&self) -> Surroundings {
        self.session.clone()
    }

    pub(super) fn now(&self) -> Duration {
        self.clock.elapsed()
    }

    pub(super) fn set_moved(&mut self, moved: Rc<dyn Fn()>) {
        self.moved = Some(moved);
    }

    /// Asks every check and move to stop (the app is closing). Nothing is waited for.
    pub(super) fn stop_all(&self) {
        for job in self.tasks.values() {
            job.stop();
        }
    }

    /// The answers of the `user-dirs.dirs` reads that have come.
    pub(super) fn folders_read(&self) -> Vec<UserDirs> {
        self.folders.1.try_iter().collect()
    }
}

/// The session's folders and the person's id. Reading the environment touches no disk.
pub(super) fn session() -> Surroundings {
    Surroundings {
        home: std::env::var_os("HOME"),
        xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
        xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
        // Unknown is a user nobody is: the check then finds the item is not theirs and refuses.
        uid: this_user().unwrap_or(u32::MAX),
    }
}

/// Does what the model asked for in Move to Trash. Any other work is not its business.
pub(super) fn run(state: &Rc<RefCell<State>>, work: Work) {
    match work {
        Work::TrashCheck { number, item } => check(state, number, &item),
        Work::TrashMove { number, check } => start_move(state, number, check),
        Work::TrashStop { number } => {
            if let Some(job) = state.borrow().trash.tasks.get(&number) {
                job.stop();
            }
        }
        Work::TrashDrop { check } => {
            state.borrow_mut().trash.checked.remove(&check);
        }
        Work::TrashMainFolders { number, user_dirs } => read_main_folders(state, number, user_dirs),
        Work::TrashMoved => {
            let moved = state.borrow().trash.moved.clone();
            if let Some(moved) = moved {
                moved();
            }
        }
        _ => {}
    }
}

fn check(state: &Rc<RefCell<State>>, number: u64, item: &Item) {
    let path = PathBuf::from(OsStr::from_bytes(&item.id.path));
    let task = start_check_for(
        path,
        item.shown(),
        state.borrow().trash.session(),
        Box::new(|| fs::read("/proc/self/mountinfo")),
        Arc::new(RealMachine { sys: "/sys".into() }),
    );
    state
        .borrow_mut()
        .trash
        .tasks
        .insert(number, Job::Check(task));
    ensure_timer(state);
}

fn start_move(state: &Rc<RefCell<State>>, number: u64, check: u64) {
    let checked = state.borrow_mut().trash.checked.remove(&check);
    let Some(checked) = checked else {
        // Nothing was passed under that number: there is nothing to move, and the model is told it has no answer.
        let now = state.borrow().trash.now();
        let work = state.borrow_mut().model.trash_moved(number, None, now);
        act(state, work);
        return;
    };
    let task = start_move_with(
        *checked,
        Box::new(local_time),
        Box::new(|| Ok(parse_mount_details(&fs::read("/proc/self/mountinfo")?))),
    );
    state
        .borrow_mut()
        .trash
        .tasks
        .insert(number, Job::Move(task));
    ensure_timer(state);
}

/// Now, as the Trash's info file writes it: local time.
fn local_time() -> Deleted {
    let now = chrono::Local::now();
    Deleted {
        year: u16::try_from(now.year()).unwrap_or(1970),
        month: u8::try_from(now.month()).unwrap_or(1),
        day: u8::try_from(now.day()).unwrap_or(1),
        hour: u8::try_from(now.hour()).unwrap_or(0),
        minute: u8::try_from(now.minute()).unwrap_or(0),
        second: u8::try_from(now.second().min(59)).unwrap_or(0),
    }
}

/// The timer looks ten times a second while the step on screen waits for a task, once a second while every task left is
/// only waited for, and not at all with none.
fn ensure_timer(state: &Rc<RefCell<State>>) {
    let mut inner = state.borrow_mut();
    let numbers: Vec<u64> = inner.trash.tasks.keys().copied().collect();
    let pace = inner.model.trash_pace(&numbers);
    if pace == TrashPace::Idle {
        inner.trash.timer.stop();
        inner.trash.pace = pace;
    } else if !inner.trash.timer.running() || inner.trash.pace != pace {
        let every = if pace == TrashPace::Fast {
            EVERY
        } else {
            SLOW_EVERY
        };
        let weak = Rc::downgrade(state);
        inner
            .trash
            .timer
            .start(TimerMode::Repeated, every, move || {
                if let Some(state) = weak.upgrade() {
                    tick(&state);
                }
            });
        inner.trash.pace = pace;
    }
}

/// Reads the heartbeat of every running task and the answer of every finished one. Never waits.
fn tick(state: &Rc<RefCell<State>>) {
    let now = state.borrow().trash.now();
    let slow = state.borrow().trash.pace == TrashPace::Slow;
    let finished: Vec<(u64, Job)> = {
        let mut inner = state.borrow_mut();
        let numbers: Vec<u64> = inner.trash.tasks.keys().copied().collect();
        let mut done = Vec::new();
        for number in numbers {
            let Some(job) = inner.trash.tasks.get(&number) else {
                continue;
            };
            if job.is_finished() {
                if let Some(job) = inner.trash.tasks.remove(&number) {
                    done.push((number, job));
                }
            } else if !slow {
                let beats = job.beats();
                inner.model.trash_beat(number, beats, now);
            }
        }
        if !slow {
            inner.model.trash_tick(now);
        }
        done
    };
    // Only waited for, and nothing ended: nothing changed, so nothing is repainted.
    if slow && finished.is_empty() {
        return;
    }
    let mut work = Vec::new();
    for (number, job) in finished {
        match job {
            Job::Check(task) => {
                let answer = match task.finish() {
                    Some(Checking::Ready(checked)) => {
                        let measured = Measured {
                            bytes: checked.bytes(),
                            items: checked.items(),
                            other_names: checked.other_names(),
                        };
                        state.borrow_mut().trash.checked.insert(number, checked);
                        CheckAnswer::Ready(measured)
                    }
                    Some(Checking::Refused(refusal)) => CheckAnswer::Refused(refusal),
                    Some(Checking::Changed) => CheckAnswer::Changed,
                    Some(Checking::Stopped) => CheckAnswer::Stopped,
                    Some(Checking::DriveGone) => CheckAnswer::DriveGone,
                    None => CheckAnswer::Lost,
                };
                work.extend(state.borrow_mut().model.trash_checked(number, answer, now));
            }
            Job::Move(task) => {
                work.extend(
                    state
                        .borrow_mut()
                        .model
                        .trash_moved(number, task.finish(), now),
                );
            }
        }
    }
    ensure_timer(state);
    // `act` paints; with nothing to do it still paints what the steps changed.
    act(state, work);
}

/// Reads `user-dirs.dirs` on a worker; the answer comes back through `news`.
fn read_main_folders(state: &Rc<RefCell<State>>, number: u64, path: PathBuf) {
    let sender = state.borrow().trash.folders.0.clone();
    let window = state.borrow().window.clone();
    let spawned = std::thread::Builder::new()
        .name("trash-main-folders".to_string())
        .spawn(move || {
            let _ = sender.send((number, read_user_dirs(&path)));
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = window.upgrade() {
                    window.global::<StorageBridge>().invoke_news();
                }
            });
        });
    if spawned.is_err() {
        state.borrow_mut().model.main_folders_read(number, Err(()));
    }
}

fn read_user_dirs(path: &Path) -> Result<Option<Vec<u8>>, ()> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let mut text = Vec::new();
    file.take(MAX_USER_DIRS + 1)
        .read_to_end(&mut text)
        .map_err(|_| ())?;
    if text.len() as u64 > MAX_USER_DIRS {
        return Err(());
    }
    Ok(Some(text))
}
