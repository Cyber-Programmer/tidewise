//! Glue only (WBS 6.25b): looks at the helper's job at start, on "Check again" and once a second while a card needs
//! it, and puts the card on the update or install screen. What was seen means what, and what each card says, is
//! `tidewise_app::reattach` and the views; reading the files is `job_look`.
//!
//! A look runs on a thread and comes back through a mailbox. Nothing here takes a lock or writes anywhere but the
//! app's own "already shown" line.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Timer, TimerMode};
use tidewise_app::job_look::{Places, boot_id, look, this_user};
use tidewise_app::reattach::{
    Answer, JobId, Reattached, Screen, StartingClock, decide, next, own_job_key,
};
use tidewise_app::shown_store::{ShownStore, state_home};

use crate::apps_window::Apps;
use crate::clean_window::Clean;
use crate::install_window::Install;
use crate::job_clock::unix_now;
use crate::remove_window::Remove;
use crate::search_window::Search;
use crate::update_window::Updates;
use crate::{CloseBridge, MainWindow, NavBridge, ReattachBridge, Screen as NavScreen};

/// Why a look was made.
#[derive(Debug, Clone, Copy)]
enum Wish {
    /// What to show.
    Card,
    /// A run this app started at this time is over: mark its status as shown.
    OwnJob(u64),
}

/// What a look's thread has to say: why it was made and what it found.
type Looked = (Wish, Answer);

struct State {
    window: slint::Weak<MainWindow>,
    updates: Updates,
    install: Install,
    apps: Apps,
    search: Search,
    remove: Remove,
    clean: Clean,
    me: u32,
    boot_id: String,
    store: ShownStore,
    mailbox: (mpsc::Sender<Looked>, mpsc::Receiver<Looked>),
    /// A look for a card is on its way.
    looking: bool,
    starting: StartingClock,
    begun: Instant,
    /// The watched job and when this app found it.
    watched: Option<(JobId, Instant)>,
    timer: Timer,
}

/// Starts the first look. Without knowing which user this is, nothing is looked at.
pub fn start(
    window: &MainWindow,
    updates: Updates,
    install: Install,
    apps: Apps,
    search: Search,
    remove: Remove,
    clean: Clean,
) {
    let Some(me) = this_user() else {
        return;
    };
    let store = ShownStore::new(
        state_home(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME")),
        me,
    );
    let state = Rc::new(RefCell::new(State {
        window: window.as_weak(),
        updates: updates.clone(),
        install: install.clone(),
        apps,
        search,
        remove: remove.clone(),
        clean: clean.clone(),
        me,
        boot_id: boot_id(),
        store,
        mailbox: mpsc::channel(),
        looking: false,
        starting: StartingClock::default(),
        begun: Instant::now(),
        watched: None,
        timer: Timer::default(),
    }));

    let handle = state.clone();
    window
        .global::<ReattachBridge>()
        .on_looked(move || looked(&handle));
    // The screens hold these for as long as they live, which is as long as the app.
    let handle = state.clone();
    let cleaner = clean.clone();
    let job_over: Rc<dyn Fn(u64)> = Rc::new(move |started| {
        cleaner.job_finished();
        spawn_look(&handle, Wish::OwnJob(started));
    });
    let handle = state.clone();
    let look_again: Rc<dyn Fn()> = Rc::new(move || spawn_look(&handle, Wish::Card));
    install.set_reattach(job_over.clone(), look_again.clone());
    remove.set_job_over(job_over.clone());
    clean.set_job_over(job_over.clone());
    updates.set_reattach(job_over, look_again);

    spawn_look(&state, Wish::Card);
}

fn spawn_look(state: &Rc<RefCell<State>>, wish: Wish) {
    let (sender, window, me, boot, store) = {
        let mut state = state.borrow_mut();
        if matches!(wish, Wish::Card) {
            if state.looking {
                return;
            }
            state.looking = true;
        }
        (
            state.mailbox.0.clone(),
            state.window.clone(),
            state.me,
            state.boot_id.clone(),
            state.store.clone(),
        )
    };
    std::thread::spawn(move || {
        let seen = look(&Places::system());
        // A run of our own is marked whether or not an earlier one was.
        let shown = match wish {
            Wish::Card => store.read(),
            Wish::OwnJob(_) => None,
        };
        let answer = decide(seen, me, &boot, shown.as_ref());
        // If the window closed meanwhile, nobody reads this and that is fine.
        let _ = sender.send((wish, answer));
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = window.upgrade() {
                window.global::<ReattachBridge>().invoke_looked();
            }
        });
    });
}

fn looked(state: &Rc<RefCell<State>>) {
    let answers: Vec<Looked> = state.borrow().mailbox.1.try_iter().collect();
    for (wish, answer) in answers {
        match wish {
            Wish::Card => {
                state.borrow_mut().looking = false;
                apply(state, answer);
            }
            Wish::OwnJob(started) => {
                let state = state.borrow();
                if let Some(key) = own_job_key(&answer, started, &state.boot_id) {
                    // Not written: the job is shown once more next time, which is harmless.
                    let _ = state.store.write(&key);
                }
            }
        }
    }
    keep_looking(state);
}

/// The card now on screen, wherever it is.
fn current(state: &State) -> Option<Reattached> {
    state
        .updates
        .reattached()
        .or_else(|| state.install.reattached())
        .or_else(|| state.remove.reattached())
        .or_else(|| state.clean.reattached())
}

/// Puts the card that follows from `answer` on its screen.
fn apply(state: &Rc<RefCell<State>>, answer: Answer) {
    let (remove, clean) = {
        let state = state.borrow();
        (state.remove.clone(), state.clean.clone())
    };
    let (updates, install, apps, search, window) = {
        let state = state.borrow();
        (
            state.updates.clone(),
            state.install.clone(),
            state.apps.clone(),
            state.search.clone(),
            state.window.upgrade(),
        )
    };
    let (before, change) = {
        let mut state = state.borrow_mut();
        let now = state.begun.elapsed().as_secs();
        let answer = state.starting.apply(answer, now);
        let before = current(&state);
        (before.clone(), next(before, answer, &state.boot_id))
    };
    let was_running = before.as_ref().is_some_and(Reattached::job_running);
    let shown = match &change.now {
        None => {
            updates.clear_reattached();
            install.clear_reattached();
            remove.clear_reattached();
            clean.clear_reattached();
            false
        }
        Some(card) => {
            // Shown in place where it already is, so the focus stays; the other screen's card goes.
            let shown = match card.screen() {
                Screen::Apps => {
                    updates.clear_reattached();
                    install.clear_reattached();
                    clean.clear_reattached();
                    remove.show_reattached(card.clone())
                }
                Screen::Clean => {
                    updates.clear_reattached();
                    install.clear_reattached();
                    remove.clear_reattached();
                    clean.show_reattached(card.clone())
                }
                Screen::Updates => {
                    clean.clear_reattached();
                    install.clear_reattached();
                    remove.clear_reattached();
                    updates.show_reattached(card.clone())
                }
                Screen::Install => {
                    clean.clear_reattached();
                    updates.clear_reattached();
                    remove.clear_reattached();
                    install.show_reattached(card.clone())
                }
            };
            let moved = before.as_ref().map(Reattached::screen) != Some(card.screen());
            if let Some(window) = window.as_ref().filter(|_| shown && moved) {
                window
                    .global::<NavBridge>()
                    .set_current(match card.screen() {
                        Screen::Apps => NavScreen::Apps,
                        Screen::Clean => NavScreen::Clean,
                        Screen::Updates => NavScreen::Updates,
                        Screen::Install => NavScreen::Search,
                    });
            }
            shown
        }
    };
    let ended_now = change.mark.is_some();
    // Marked only once it is really on screen.
    if let Some(key) = change.mark.filter(|_| shown) {
        let _ = state.borrow().store.write(&key);
    }
    let running = change.now.as_ref().is_some_and(Reattached::job_running);
    // A job this app did not start has ended: watched until now, or found over.
    if !running && (was_running || ended_now) {
        clean.job_finished();
    }
    if was_running && !running {
        // The question is moot once the job is over, and what was read before is old.
        if let Some(window) = &window {
            window.global::<CloseBridge>().set_open(false);
        }
        apps.reload();
        search.refresh();
    } else if !running {
        // A job that stopped reporting may still have changed things by the time its card does ("result unknown",
        // which says to check Apps): look, and read again only if pacman's database moved.
        apps.refresh_if_changed();
        search.refresh_if_changed();
    }
    {
        let mut state = state.borrow_mut();
        state.watched = match &change.now {
            Some(Reattached::Watching(watching)) => match state.watched {
                Some((id, since)) if id == watching.id => Some((id, since)),
                _ => Some((watching.id, Instant::now())),
            },
            _ => None,
        };
    }
    tick_watched(state);
}

/// "Running for …" and the live figures of a watched job.
fn tick_watched(state: &Rc<RefCell<State>>) {
    let remove = state.borrow().remove.clone();
    let (watched, updates, install, clean) = {
        let state = state.borrow();
        (
            state.watched,
            state.updates.clone(),
            state.install.clone(),
            state.clean.clone(),
        )
    };
    let Some((id, since)) = watched else {
        return;
    };
    let watched_for = since.elapsed().as_secs();
    let running_for = unix_now().saturating_sub(id.started_at);
    if updates.reattached().is_some() {
        updates.reattached_tick(watched_for, running_for);
    } else if remove.reattached().is_some() {
        remove.reattached_tick(watched_for, running_for);
    } else if clean.reattached().is_none() {
        // The Cleaner's card shows no clock.
        install.reattached_tick(watched_for, running_for);
    }
}

/// Runs the one-second timer exactly while the card on screen asks for it.
fn keep_looking(state: &Rc<RefCell<State>>) {
    let borrowed = state.borrow();
    let wanted = current(&borrowed).is_some_and(|card| card.looks_again());
    if !wanted {
        borrowed.timer.stop();
    } else if !borrowed.timer.running() {
        let weak = Rc::downgrade(state);
        borrowed
            .timer
            .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                if let Some(state) = weak.upgrade() {
                    second(&state);
                }
            });
    }
}

/// Nothing is read or painted while the window is hidden or minimised (budget: live figures pause).
fn second(state: &Rc<RefCell<State>>) {
    let visible = state
        .borrow()
        .window
        .upgrade()
        .is_some_and(|window| window.window().is_visible() && !window.window().is_minimized());
    if !visible {
        return;
    }
    if current(&state.borrow()).is_some_and(|card| card.looks_again()) {
        tick_watched(state);
        spawn_look(state, Wish::Card);
    } else {
        state.borrow().timer.stop();
    }
}
