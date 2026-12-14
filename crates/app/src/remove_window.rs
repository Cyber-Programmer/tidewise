//! Glue between the removal screen and the tested code (WBS 7.2 to 7.4). It decides nothing about wording or state:
//! `RemoveModel` holds the state and words it, and this file copies the result into Slint and runs pacman's dry run
//! and the helper on worker threads.
//!
//! The model never leaves the UI thread. A worker puts its answer in a mailbox (a channel) and asks the UI thread,
//! through a weak window handle, to fire `checked` or `job-event`. A dry run whose answer is no longer wanted is
//! dropped by the model. Closing the window ends the app, not the helper.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tidewise_app::helper_run::{JobEnd, run_helper};
use tidewise_app::install_view::StageState;
use tidewise_app::job::{JobTicket, elapsed_text};
use tidewise_app::job_look::{Places, lock_age_after};
use tidewise_app::job_view::{JobCard, KEEP_ON, KEEP_ON_DETAIL};
use tidewise_app::reattach::{LockAge, Reattached};
use tidewise_app::remove_model::{CheckTicket, Checked, Ended, RemoveModel, RemoveView};
use tidewise_app::remove_view::{CardView, Origin, Primary};
use tidewise_helper_protocol::Event;
use tidewise_pacman::{RemovalCheck, RemovalError};

use crate::apps_window::Apps;
use crate::job_clock::{JobClock, unix_now};
use crate::search_window::Search;
use crate::{
    AppsBridge, CloseBridge, InstallStageData, InstallStageState, JobPanelData, MainWindow,
    RemoveBridge, RemoveCardData, RemoveKind, RemoveRowData, RemoveSectionData,
};

/// What a worker thread has to say about the dry run or job of this number.
enum News {
    Checked(Result<Checked, RemovalError>),
    Event(Event),
    /// How the helper ended, and what was known about pacman's `db.lck` then.
    Ended(JobEnd, LockAge),
}

type Message = (u64, News);

/// Everything the removal screen owns. Lives on the UI thread only.
struct Screen {
    window: slint::Weak<MainWindow>,
    model: RemoveModel,
    mailbox: (mpsc::Sender<Message>, mpsc::Receiver<Message>),
    apps: Apps,
    search: Search,
    clock: JobClock,
    /// The view as last painted, and a number that grows with every different card.
    shown: RemoveView,
    serial: i32,
    /// When the last helper run was started here (Unix seconds).
    started: u64,
    /// Told that a run started here is over, with when it started.
    job_over: Option<Rc<dyn Fn(u64)>>,
}

/// The removal, as the rest of the app sees it.
#[derive(Clone)]
pub struct Remove {
    screen: Rc<RefCell<Screen>>,
}

/// Connects the window to the model.
pub fn start(window: &MainWindow, apps: Apps, search: Search) -> Remove {
    let screen = Rc::new(RefCell::new(Screen {
        window: window.as_weak(),
        model: RemoveModel::default(),
        mailbox: mpsc::channel(),
        apps,
        search,
        clock: JobClock::default(),
        shown: RemoveView::default(),
        serial: 0,
        started: 0,
        job_over: None,
    }));

    let apps_bridge = window.global::<AppsBridge>();
    let handle = screen.clone();
    apps_bridge.on_uninstall_clicked(move |name| {
        open(&handle, Origin::Package, vec![name.to_string()]);
    });
    let handle = screen.clone();
    apps_bridge.on_review_orphans(move || {
        let names = handle.borrow().apps.ticked_orphans();
        open(&handle, Origin::Orphans, names);
    });

    let bridge = window.global::<RemoveBridge>();
    let handle = screen.clone();
    bridge.on_primary(move || primary(&handle));
    let handle = screen.clone();
    bridge.on_back(move || {
        handle.borrow_mut().model.back();
        repaint(&handle);
    });
    let handle = screen.clone();
    bridge.on_toggle_details(move || {
        handle.borrow_mut().model.toggle_details();
        repaint(&handle);
    });
    let handle = screen.clone();
    bridge.on_checked(move || news(&handle));
    let handle = screen.clone();
    bridge.on_job_event(move || news(&handle));

    Remove { screen }
}

impl Remove {
    /// The helper is running for a removal.
    pub fn job_running(&self) -> bool {
        self.screen.borrow().model.job_running()
    }

    /// The card about a removal this app did not start, if this screen holds one.
    pub fn reattached(&self) -> Option<Reattached> {
        self.screen.borrow().model.reattached().cloned()
    }

    /// `false`: the screen is busy with something the user asked for.
    pub fn show_reattached(&self, card: Reattached) -> bool {
        let shown = self.screen.borrow_mut().model.show_reattached(card);
        repaint(&self.screen);
        shown
    }

    pub fn clear_reattached(&self) {
        self.screen.borrow_mut().model.clear_reattached();
        if !self.job_running()
            && let Some(window) = self.screen.borrow().window.upgrade()
        {
            window.global::<RemoveBridge>().set_elapsed("".into());
        }
        repaint(&self.screen);
    }

    /// One second of a watched job. `running_for`: seconds since the job started.
    pub fn reattached_tick(&self, watched_for: u64, running_for: u64) {
        {
            let mut state = self.screen.borrow_mut();
            state.model.tick(watched_for);
            if let Some(window) = state.window.upgrade() {
                window
                    .global::<RemoveBridge>()
                    .set_elapsed(elapsed_text(running_for).into());
            }
        }
        repaint(&self.screen);
    }

    /// Who to tell that a helper run started here is over.
    pub fn set_job_over(&self, job_over: Rc<dyn Fn(u64)>) {
        self.screen.borrow_mut().job_over = Some(job_over);
    }
}

fn open(screen: &Rc<RefCell<Screen>>, origin: Origin, targets: Vec<String>) {
    if targets.is_empty() {
        return;
    }
    let ticket = {
        let mut state = screen.borrow_mut();
        let sizes = state.apps.installed_sizes();
        state.model.open(origin, targets, sizes)
    };
    if let Some(ticket) = ticket {
        spawn_check(screen, ticket);
    }
    repaint(screen);
}

fn primary(screen: &Rc<RefCell<Screen>>) {
    let which = screen
        .borrow()
        .shown
        .card
        .as_ref()
        .and_then(|card| card.primary.as_ref().map(|(which, _)| *which));
    match which {
        Some(Primary::Uninstall) => {
            let job = screen.borrow_mut().model.confirm();
            if let Some(job) = job {
                spawn_job(screen, job);
            }
            repaint(screen);
        }
        Some(Primary::Refresh) => {
            screen.borrow_mut().model.back();
            repaint(screen);
            let apps = screen.borrow().apps.clone();
            apps.reload();
        }
        Some(Primary::BackToApps | Primary::BackToCleanUp) => {
            screen.borrow_mut().model.back();
            repaint(screen);
        }
        None => {}
    }
}

/// Hands `news` about `number` to the UI thread. If the window closed meanwhile, nobody reads it and that is fine.
fn tell(sender: &mpsc::Sender<Message>, window: &slint::Weak<MainWindow>, number: u64, news: News) {
    let checked = matches!(news, News::Checked(_));
    let _ = sender.send((number, news));
    let window = window.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let bridge = window.global::<RemoveBridge>();
            if checked {
                bridge.invoke_checked();
            } else {
                bridge.invoke_job_event();
            }
        }
    });
}

fn spawn_check(screen: &Rc<RefCell<Screen>>, ticket: CheckTicket) {
    let (sender, window) = {
        let state = screen.borrow();
        (state.mailbox.0.clone(), state.window.clone())
    };
    std::thread::spawn(move || {
        let result = dry_run(&ticket.targets);
        tell(&sender, &window, ticket.number, News::Checked(result));
    });
}

/// pacman only reads here: the installed list, the groups and `-Rs --print`.
fn dry_run(targets: &[String]) -> Result<Checked, RemovalError> {
    let check = tidewise_pacman::removal_dry_run(targets)?;
    let protection = match &check {
        RemovalCheck::Protected(found) => {
            let names: Vec<String> = found.iter().map(|p| p.name.clone()).collect();
            tidewise_pacman::protection(&names)?
        }
        _ => Vec::new(),
    };
    Ok(Checked { check, protection })
}

/// Runs the helper on its own thread. `run_helper` blocks until the helper is gone.
fn spawn_job(screen: &Rc<RefCell<Screen>>, job: JobTicket) {
    let (sender, window) = {
        let mut state = screen.borrow_mut();
        state.started = unix_now();
        (state.mailbox.0.clone(), state.window.clone())
    };
    std::thread::spawn(move || {
        let number = job.number;
        let end = run_helper(job.request, |event| {
            tell(&sender, &window, number, News::Event(event));
        });
        let lock = lock_age_after(&end, &Places::system());
        tell(&sender, &window, number, News::Ended(end, lock));
    });
}

/// Hands everything in the mailbox to the model, then paints once.
fn news(screen: &Rc<RefCell<Screen>>) {
    let news: Vec<Message> = screen.borrow().mailbox.1.try_iter().collect();
    if news.is_empty() {
        return;
    }
    let mut ended = Ended::default();
    {
        let model = &mut screen.borrow_mut().model;
        for (number, news) in news {
            match news {
                News::Checked(result) => model.checked(number, result),
                News::Event(event) => model.job_event(number, event),
                News::Ended(end, lock) => {
                    model.set_lock_age(lock);
                    let now = model.job_ended(number, end);
                    ended.changed |= now.changed;
                    ended.recheck = now.recheck.or(ended.recheck.take());
                }
            }
        }
    }
    time_job(screen);
    repaint(screen);
    if ended.changed {
        // The run may have left a status behind: it has been seen here.
        let (tell, started, apps, search) = {
            let state = screen.borrow();
            (
                state.job_over.clone(),
                state.started,
                state.apps.clone(),
                state.search.clone(),
            )
        };
        if let Some(tell) = tell {
            tell(started);
        }
        apps.reload();
        search.refresh();
    }
    if let Some(ticket) = ended.recheck {
        spawn_check(screen, ticket);
    }
}

/// Runs the clock from the helper's first word to the end of the job.
fn time_job(screen: &Rc<RefCell<Screen>>) {
    let state = screen.borrow();
    let Some(window) = state.window.upgrade() else {
        return;
    };
    if state.model.job_heard() {
        if !state.clock.running() {
            window
                .global::<RemoveBridge>()
                .set_elapsed(elapsed_text(0).into());
            let weak = Rc::downgrade(screen);
            state.clock.start(move |seconds| {
                if let Some(screen) = weak.upgrade() {
                    tick(&screen, seconds);
                }
            });
        }
    } else if !state.model.job_running() {
        state.clock.stop();
        window.global::<RemoveBridge>().set_elapsed("".into());
        // The question is moot once the job is over.
        window.global::<CloseBridge>().set_open(false);
    }
}

/// One second of a running job: the time, the last activity and the details move on.
fn tick(screen: &Rc<RefCell<Screen>>, seconds: u64) {
    {
        let mut state = screen.borrow_mut();
        state.model.tick(seconds);
        if let Some(window) = state.window.upgrade() {
            window
                .global::<RemoveBridge>()
                .set_elapsed(elapsed_text(seconds).into());
        }
    }
    repaint(screen);
}

/// Copies the model's view into the Slint window.
fn repaint(screen: &Rc<RefCell<Screen>>) {
    let mut state = screen.borrow_mut();
    let Some(window) = state.window.upgrade() else {
        return;
    };
    let view = state.model.view();
    let bridge = window.global::<RemoveBridge>();
    bridge.set_open(view.open);
    if let Some(running) = &view.running {
        bridge.set_kind(RemoveKind::Running);
        show_running(&bridge, running);
    } else if let Some(card) = &view.card {
        bridge.set_kind(RemoveKind::Card);
        // A different card takes the focus and starts at its top; the same one is left alone.
        if state.shown.card.as_ref() != Some(card) || state.shown.note != view.note {
            state.serial = state.serial.wrapping_add(1);
            bridge.set_card(card_data(card, &view.note));
            bridge.set_sections(sections(card));
            bridge.set_serial(state.serial);
        }
    } else {
        bridge.set_kind(RemoveKind::Checking);
        bridge.set_checking(view.checking.as_str().into());
    }
    state.shown = view;
}

fn strings(items: &[String]) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.iter().map(|s| s.as_str().into()).collect();
    ModelRc::new(VecModel::from(items))
}

fn card_data(card: &CardView, note: &str) -> RemoveCardData {
    RemoveCardData {
        title: card.title.as_str().into(),
        body: strings(&card.body),
        notes: strings(&card.notes),
        after: card.after.as_str().into(),
        list_heading: card.list_heading.as_str().into(),
        list: strings(&card.list),
        show_all: card.show_all.as_str().into(),
        command_intro: card.command_intro.as_str().into(),
        commands: strings(&card.commands),
        technical: strings(&card.technical),
        primary: card
            .primary
            .as_ref()
            .map(|(_, words)| words.as_str())
            .unwrap_or_default()
            .into(),
        danger: matches!(card.primary, Some((Primary::Uninstall, _))),
        secondary: card.secondary.as_str().into(),
        footnote: card.footnote.as_str().into(),
        note: note.into(),
    }
}

fn sections(card: &CardView) -> ModelRc<RemoveSectionData> {
    let sections: Vec<RemoveSectionData> = card
        .sections
        .iter()
        .map(|section| {
            let rows: Vec<RemoveRowData> = section
                .rows
                .iter()
                .map(|row| RemoveRowData {
                    name: row.name.as_str().into(),
                    version: row.version.as_str().into(),
                    size: row.size.as_str().into(),
                    chip: row.chip.as_str().into(),
                })
                .collect();
            RemoveSectionData {
                heading: section.heading.as_str().into(),
                rows: ModelRc::new(VecModel::from(rows)),
            }
        })
        .collect();
    ModelRc::new(VecModel::from(sections))
}

fn show_running(bridge: &RemoveBridge, card: &JobCard) {
    bridge.set_running_title(card.title.as_str().into());
    bridge.set_running_body(card.body.as_str().into());
    bridge.set_running_hint(card.hint.as_str().into());
    let stages: Vec<InstallStageData> = card
        .stages
        .iter()
        .map(|stage| InstallStageData {
            label: stage.label.as_str().into(),
            detail: stage.detail.as_str().into(),
            state: match stage.state {
                StageState::Done => InstallStageState::Done,
                StageState::Now => InstallStageState::Now,
                StageState::Later => InstallStageState::Later,
            },
        })
        .collect();
    bridge.set_stages(ModelRc::new(VecModel::from(stages)));
    bridge.set_percent(i32::from(card.percent));
    bridge.set_percent_text(card.percent_text.as_str().into());
    bridge.set_indeterminate(card.indeterminate);
    let panel = &card.panel;
    bridge.set_job(JobPanelData {
        now_line: panel.now_line.as_str().into(),
        status: panel.status.as_str().into(),
        net_note: panel.net_note.as_str().into(),
        keep_on: panel.keep_on,
        keep_on_title: if panel.keep_on { KEEP_ON } else { "" }.into(),
        keep_on_body: if panel.keep_on { KEEP_ON_DETAIL } else { "" }.into(),
        details_open: panel.details_open,
        details: panel.details.as_str().into(),
        offer_details: panel.offer_details,
    });
}
