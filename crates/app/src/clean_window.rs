//! Glue between the Cleaner screen and the tested code (WBS 8.5). It decides nothing about wording or state:
//! `CleanModel` holds the state and words it, and this file reads the machine and runs the clean on worker threads and
//! copies the model's view into Slint.
//!
//! The model never leaves the UI thread. A worker puts its answer in a mailbox (a channel) and asks the UI thread,
//! through a weak window handle, to fire `news`.

use std::cell::RefCell;
use std::env::var_os;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use tidewise_app::clean_model::{CleanModel, Findings, Work};
use tidewise_app::clean_run::{CleanNews, CleanPlanned, CleanSystem, run_clean};
use tidewise_app::clean_scan::read_packages;
use tidewise_app::clean_view::{CardView, Group, Overview, Press, Row, Running, StageState, View};
use tidewise_app::helper_request::HelperRequest;
use tidewise_app::helper_run::{JobEnd, run_helper};
use tidewise_app::job::Closing;
use tidewise_app::job_look::{Places, lock_age_after};
use tidewise_app::reattach::{LockAge, Reattached};
use tidewise_core::app_caches::{self, AppCaches, CacheDeleted, CacheHomeRefusal, CacheProgress};
use tidewise_core::cache_home::CacheHome;
use tidewise_core::free_space::{self, FreeSpace};
use tidewise_core::mountinfo::{Mount, parse_mountinfo};
use tidewise_core::trash::{
    Emptied, LOOK_LIMIT, Scan, Trash, TrashProgress, empty_trash, home_trash, scan_trash,
};
use tidewise_core::walk::Limits;
use tidewise_helper_protocol::Event;

use crate::apps_window::Apps;
use crate::{
    CleanBridge, CleanCardData, CleanGroupData, CleanKind, CleanLookData, CleanPress, CleanRowData,
    CleanSectionData, CleanStageData, CloseBridge, MainWindow, NavBridge, Screen as NavScreen,
};

/// What a worker thread has to say about the scan or run of this number.
enum News {
    Scanned(Box<Findings>),
    Run(CleanNews),
}

type Message = (u64, News);

/// The lists the screen shows. Each is changed in place, so that a tick does not rebuild the rows and lose the
/// keyboard focus.
#[derive(Default)]
struct Lists {
    groups: Rc<VecModel<CleanGroupData>>,
    look: Rc<VecModel<CleanLookData>>,
    checks: Rc<VecModel<CleanRowData>>,
    keep_labels: Rc<VecModel<SharedString>>,
    keep_sizes: Rc<VecModel<SharedString>>,
    age_labels: Rc<VecModel<SharedString>>,
    age_sizes: Rc<VecModel<SharedString>>,
}

/// Everything the Cleaner owns. Lives on the UI thread only.
struct Screen {
    window: slint::Weak<MainWindow>,
    model: CleanModel,
    mailbox: (mpsc::Sender<Message>, mpsc::Receiver<Message>),
    apps: Apps,
    lists: Lists,
    /// The title of the card last painted, and a number that grows with every different card.
    shown: String,
    serial: i32,
    /// When the last helper run was started here (Unix seconds).
    started: u64,
    /// Told that a run started here is over, with when it started.
    job_over: Option<Rc<dyn Fn(u64)>>,
}

/// The Cleaner, as the rest of the app sees it.
#[derive(Clone)]
pub struct Clean {
    screen: Rc<RefCell<Screen>>,
}

/// Connects the window to the model.
pub fn start(window: &MainWindow, apps: Apps) -> Clean {
    let screen = Rc::new(RefCell::new(Screen {
        window: window.as_weak(),
        model: CleanModel::default(),
        mailbox: mpsc::channel(),
        apps,
        lists: Lists::default(),
        shown: String::new(),
        serial: 0,
        started: 0,
        job_over: None,
    }));

    let bridge = window.global::<CleanBridge>();
    {
        let lists = &screen.borrow().lists;
        bridge.set_groups(ModelRc::from(lists.groups.clone()));
        bridge.set_look(ModelRc::from(lists.look.clone()));
        bridge.set_checks(ModelRc::from(lists.checks.clone()));
        bridge.set_keep_labels(ModelRc::from(lists.keep_labels.clone()));
        bridge.set_keep_sizes(ModelRc::from(lists.keep_sizes.clone()));
        bridge.set_age_labels(ModelRc::from(lists.age_labels.clone()));
        bridge.set_age_sizes(ModelRc::from(lists.age_sizes.clone()));
    }

    let handle = screen.clone();
    bridge.on_opened(move || {
        // Deferred: the screen is still being built when it says it was opened.
        let handle = handle.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let work = handle.borrow_mut().model.opened();
            act(&handle, work);
        });
    });
    let handle = screen.clone();
    bridge.on_press(move |press| {
        if let Some(press) = press_of(press) {
            let work = handle.borrow_mut().model.press(press);
            act(&handle, work);
        }
    });
    let handle = screen.clone();
    bridge.on_toggle_group(move |id| {
        let group = match id {
            0 => Group::OldVersions,
            1 => Group::RemovedApps,
            _ => Group::AppCaches,
        };
        handle.borrow_mut().model.toggle_group(group);
        repaint(&handle);
    });
    let handle = screen.clone();
    bridge.on_keep_chosen(move |index| {
        handle.borrow_mut().model.choose_keep(position(index));
        repaint(&handle);
    });
    let handle = screen.clone();
    bridge.on_age_chosen(move |index| {
        handle.borrow_mut().model.choose_age(position(index));
        repaint(&handle);
    });
    let handle = screen.clone();
    bridge.on_toggle_row(move |index| {
        handle.borrow_mut().model.toggle_row(position(index));
        repaint(&handle);
    });
    let handle = screen.clone();
    bridge.on_news(move || news(&handle));

    repaint(&screen);
    Clean { screen }
}

impl Clean {
    /// What closing the window would do to the running clean.
    pub fn closing(&self) -> Option<Closing> {
        self.screen.borrow().model.closing()
    }

    /// The card about a clean this app did not start, if this screen holds one.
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
        repaint(&self.screen);
        // The screen may be the one showing: look again.
        let work = {
            let mut state = self.screen.borrow_mut();
            let shown = state.window.upgrade().is_some_and(|window| {
                window.global::<NavBridge>().get_current() == NavScreen::Clean
            });
            if shown { state.model.opened() } else { None }
        };
        act(&self.screen, work);
    }

    /// A helper job ended, here or elsewhere: what was read may be old.
    pub fn job_finished(&self) {
        self.screen.borrow_mut().model.job_finished();
    }

    /// Who to tell that a helper run started here is over.
    pub fn set_job_over(&self, job_over: Rc<dyn Fn(u64)>) {
        self.screen.borrow_mut().job_over = Some(job_over);
    }
}

fn position(index: i32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

fn press_of(press: CleanPress) -> Option<Press> {
    Some(match press {
        CleanPress::None => return None,
        CleanPress::Review => Press::Review,
        CleanPress::ShowCaches => Press::ShowCaches,
        CleanPress::TrashReview => Press::TrashReview,
        CleanPress::LogsReview => Press::LogsReview,
        CleanPress::OpenApps => Press::OpenApps,
        CleanPress::ScanAgain => Press::ScanAgain,
        CleanPress::Confirm => Press::Confirm,
        CleanPress::Back => Press::Back,
        CleanPress::ReviewAgain => Press::ReviewAgain,
        CleanPress::BackToCleanUp => Press::BackToCleanUp,
    })
}

fn press_data(press: Press) -> CleanPress {
    match press {
        Press::Review => CleanPress::Review,
        Press::ShowCaches => CleanPress::ShowCaches,
        Press::TrashReview => CleanPress::TrashReview,
        Press::LogsReview => CleanPress::LogsReview,
        Press::OpenApps => CleanPress::OpenApps,
        Press::ScanAgain => CleanPress::ScanAgain,
        Press::Confirm => CleanPress::Confirm,
        Press::Back => CleanPress::Back,
        Press::ReviewAgain => CleanPress::ReviewAgain,
        Press::BackToCleanUp => CleanPress::BackToCleanUp,
    }
}

/// Does what the model asked for, and paints.
fn act(screen: &Rc<RefCell<Screen>>, work: Option<Work>) {
    match work {
        None => {}
        Some(Work::Scan(number)) => spawn_scan(screen, number),
        Some(Work::Run(number, planned)) => spawn_run(screen, number, *planned),
        Some(Work::OpenApps) => {
            let (apps, window) = {
                let state = screen.borrow();
                (state.apps.clone(), state.window.upgrade())
            };
            apps.show_orphans();
            if let Some(window) = window {
                window.global::<NavBridge>().set_current(NavScreen::Apps);
            }
        }
    }
    repaint(screen);
}

/// Hands `news` about `number` to the UI thread. If the window closed meanwhile, nobody reads it and that is fine.
fn tell(sender: &mpsc::Sender<Message>, window: &slint::Weak<MainWindow>, number: u64, news: News) {
    let _ = sender.send((number, news));
    let window = window.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            window.global::<CleanBridge>().invoke_news();
        }
    });
}

fn spawn_scan(screen: &Rc<RefCell<Screen>>, number: u64) {
    let (sender, window) = {
        let state = screen.borrow();
        (state.mailbox.0.clone(), state.window.clone())
    };
    std::thread::spawn(move || {
        let found = look();
        tell(&sender, &window, number, News::Scanned(Box::new(found)));
    });
}

fn mounts() -> Vec<Mount> {
    fs::read("/proc/self/mountinfo")
        .map(|text| parse_mountinfo(&text))
        .unwrap_or_default()
}

/// Reads everything the screen offers, as the person. Nothing is changed.
fn look() -> Findings {
    let home = var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let uid = tidewise_core::processes::own_uid(Path::new("/proc"));
    let cache_home = CacheHome::new(
        var_os("XDG_CACHE_HOME").as_deref(),
        var_os("XDG_DATA_HOME").as_deref(),
        var_os("XDG_CONFIG_HOME").as_deref(),
        var_os("HOME").as_deref(),
    );
    let caches = match (cache_home, uid) {
        (Some(cache_home), Some(uid)) => {
            let started = Instant::now();
            app_caches::scan(
                &cache_home,
                Path::new("/proc"),
                uid,
                &Limits::default(),
                &|| started.elapsed(),
            )
        }
        _ => Err(CacheHomeRefusal::ProcessesUnknown),
    };
    let trash = uid.map_or_else(Trash::default, |uid| {
        let started = Instant::now();
        scan_trash(
            &Scan {
                home_trash: home_trash(
                    var_os("XDG_DATA_HOME").as_deref(),
                    var_os("HOME").as_deref(),
                ),
                mounts: mounts(),
                uid,
                limits: Limits::default(),
                look_limit: LOOK_LIMIT,
            },
            Arc::new(move || started.elapsed()),
        )
    });
    let now_us = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
        });
    Findings {
        packages: read_packages().map_err(|error| error.to_string()),
        caches,
        trash,
        journal: tidewise_journal::read_journal(),
        now_us,
        home,
    }
}

/// This machine, for one run.
struct Machine;

impl CleanSystem for Machine {
    fn helper(
        &mut self,
        request: HelperRequest,
        on_event: &mut dyn FnMut(Event),
    ) -> (JobEnd, LockAge) {
        let end = run_helper(request, on_event);
        let lock = lock_age_after(&end, &Places::system());
        (end, lock)
    }

    fn delete_caches(
        &mut self,
        caches: &AppCaches,
        names: &[OsString],
        progress: &mut dyn FnMut(CacheProgress),
    ) -> Result<Vec<CacheDeleted>, CacheHomeRefusal> {
        let Some(uid) = tidewise_core::processes::own_uid(Path::new("/proc")) else {
            return Err(CacheHomeRefusal::ProcessesUnknown);
        };
        app_caches::delete_caches(caches, names, Path::new("/proc"), uid, progress)
    }

    fn empty_trash(&mut self, trash: &Trash, progress: &mut dyn FnMut(TrashProgress)) -> Emptied {
        match tidewise_core::processes::own_uid(Path::new("/proc")) {
            Some(uid) => empty_trash(trash, uid, progress),
            None => Emptied::default(),
        }
    }

    fn free_space(&mut self, paths: &[PathBuf]) -> FreeSpace {
        free_space::measure(paths, &mounts())
    }
}

/// Runs the confirmed clean on its own thread.
fn spawn_run(screen: &Rc<RefCell<Screen>>, number: u64, planned: CleanPlanned) {
    let (sender, window) = {
        let mut state = screen.borrow_mut();
        state.started = crate::job_clock::unix_now();
        (state.mailbox.0.clone(), state.window.clone())
    };
    std::thread::spawn(move || {
        run_clean(&mut Machine, planned, &mut |news| {
            tell(&sender, &window, number, News::Run(news));
        });
    });
}

/// Hands everything in the mailbox to the model, then paints once.
fn news(screen: &Rc<RefCell<Screen>>) {
    let news: Vec<Message> = screen.borrow().mailbox.1.try_iter().collect();
    if news.is_empty() {
        return;
    }
    let mut ran_helper = false;
    let mut over = false;
    {
        let model = &mut screen.borrow_mut().model;
        for (number, news) in news {
            match news {
                News::Scanned(found) => model.scanned(number, *found),
                News::Run(news) => {
                    if let CleanNews::Done(end) = &news {
                        over = true;
                        // A closed password window ran no job.
                        ran_helper = end
                            .helper
                            .as_ref()
                            .is_some_and(|(end, _)| !matches!(end, JobEnd::PromptClosed));
                    }
                    model.run_news(number, news);
                }
            }
        }
    }
    repaint(screen);
    if over {
        let (tell, started, apps, window) = {
            let state = screen.borrow();
            (
                state.job_over.clone(),
                state.started,
                state.apps.clone(),
                state.window.upgrade(),
            )
        };
        // The run may have left a status behind: it has been seen here.
        if let Some(tell) = tell.filter(|_| ran_helper) {
            tell(started);
        }
        if let Some(window) = window {
            window.global::<CloseBridge>().set_open(false);
        }
        apps.refresh_if_changed();
    }
}

/// Makes `model` hold `new`, row by row where the count is the same.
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

fn strings(items: &[String]) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.iter().map(|s| s.as_str().into()).collect();
    ModelRc::new(VecModel::from(items))
}

fn words<'a>(items: impl Iterator<Item = &'a String>) -> Vec<SharedString> {
    items.map(|item| item.as_str().into()).collect()
}

fn row_data(row: &Row) -> CleanRowData {
    CleanRowData {
        title: row.title.as_str().into(),
        detail: row.detail.as_str().into(),
        meta: row.meta.as_str().into(),
        chip: row.chip.as_str().into(),
        checkable: row.check.is_some(),
        checked: row.check == Some(true),
    }
}

/// Copies the model's view into the Slint window.
fn repaint(screen: &Rc<RefCell<Screen>>) {
    let mut state = screen.borrow_mut();
    let Some(window) = state.window.upgrade() else {
        return;
    };
    let view = state.model.view();
    let bridge = window.global::<CleanBridge>();
    match view {
        View::Scanning => {
            state.shown.clear();
            bridge.set_kind(CleanKind::Scanning);
        }
        View::Overview(overview) => {
            state.shown.clear();
            show_overview(&bridge, &state.lists, &overview);
            bridge.set_kind(CleanKind::Overview);
        }
        View::Card(card) => {
            // A different card takes the focus and starts at its top; the same one is left alone.
            let shown = format!("card {}", card.title);
            if state.shown != shown {
                state.shown = shown;
                state.serial = state.serial.wrapping_add(1);
                show_card(&bridge, &state.lists, &card);
                bridge.set_serial(state.serial);
            } else {
                show_card(&bridge, &state.lists, &card);
            }
            bridge.set_kind(CleanKind::Card);
        }
        View::Running(running) => {
            state.shown = "running".to_string();
            show_running(&bridge, &running);
            bridge.set_kind(CleanKind::Running);
        }
    }
}

fn show_overview(bridge: &CleanBridge, lists: &Lists, overview: &Overview) {
    bridge.set_selected(overview.selected.as_str().into());
    bridge.set_review(overview.review.as_str().into());
    let keep = overview
        .groups
        .iter()
        .find(|group| !group.picker.is_empty());
    if let Some(group) = keep {
        sync(
            &lists.keep_labels,
            words(group.picker.iter().map(|choice| &choice.label)),
        );
        sync(
            &lists.keep_sizes,
            words(group.picker.iter().map(|choice| &choice.size)),
        );
        bridge.set_keep_current(i32::try_from(group.picker_current).unwrap_or(0));
    }
    let groups = overview
        .groups
        .iter()
        .map(|group| CleanGroupData {
            id: match group.id {
                Group::OldVersions => 0,
                Group::RemovedApps => 1,
                Group::AppCaches => 2,
            },
            checked: group.checked,
            size: group.size.as_str().into(),
            title: group.title.as_str().into(),
            password: group.password,
            detail: group.detail.as_str().into(),
            keep: !group.picker.is_empty(),
            link: group.link.as_str().into(),
        })
        .collect();
    sync(&lists.groups, groups);
    let look = overview
        .look
        .iter()
        .map(|entry| CleanLookData {
            size_note: entry.size_note.as_str().into(),
            press: press_data(entry.press),
            size: entry.size.as_str().into(),
            title: entry.title.as_str().into(),
            detail: entry.detail.as_str().into(),
            button: entry.button.as_str().into(),
        })
        .collect();
    sync(&lists.look, look);
    let (title, body) = overview.refusal.clone().unwrap_or_default();
    bridge.set_refusal_title(title.into());
    bridge.set_refusal_body(body.into());
    bridge.set_refusal_technical(strings(&overview.refusal_technical));
    bridge.set_waiting(overview.waiting.as_str().into());
    bridge.set_skipped(strings(&overview.skipped));
    let (title, body) = overview.empty.clone().unwrap_or_default();
    bridge.set_empty_title(title.into());
    bridge.set_empty_body(body.into());
}

fn show_card(bridge: &CleanBridge, lists: &Lists, card: &CardView) {
    // A list with checkboxes is changed in place; the others are only read.
    let (checks, sections): (Vec<_>, Vec<_>) = card
        .sections
        .iter()
        .partition(|section| section.rows.iter().any(|row| row.check.is_some()));
    sync(
        &lists.checks,
        checks
            .iter()
            .flat_map(|section| &section.rows)
            .map(row_data)
            .collect(),
    );
    let sections: Vec<CleanSectionData> = sections
        .iter()
        .map(|section| CleanSectionData {
            heading: section.heading.as_str().into(),
            rows: ModelRc::new(VecModel::from(
                section.rows.iter().map(row_data).collect::<Vec<_>>(),
            )),
        })
        .collect();
    bridge.set_sections(ModelRc::new(VecModel::from(sections)));
    sync(
        &lists.age_labels,
        words(card.picker.iter().map(|choice| &choice.label)),
    );
    sync(
        &lists.age_sizes,
        words(card.picker.iter().map(|choice| &choice.size)),
    );
    bridge.set_age_current(i32::try_from(card.picker_current).unwrap_or(0));
    let button = |button: &Option<(Press, String)>| {
        button.as_ref().map_or(
            (CleanPress::None, SharedString::default()),
            |(press, text)| (press_data(*press), text.as_str().into()),
        )
    };
    let (primary, primary_text) = button(&card.primary);
    let (secondary, secondary_text) = button(&card.secondary);
    bridge.set_card(CleanCardData {
        title: card.title.as_str().into(),
        body: strings(&card.body),
        picker_label: card.picker_label.as_str().into(),
        inset: strings(&card.inset),
        after: strings(&card.after),
        commands: strings(&card.commands),
        technical: strings(&card.technical),
        primary,
        primary_text,
        danger: card.danger,
        secondary,
        secondary_text,
        note: card.note.as_str().into(),
    });
}

fn show_running(bridge: &CleanBridge, running: &Running) {
    bridge.set_running_title(running.title.as_str().into());
    let stages: Vec<CleanStageData> = running
        .stages
        .iter()
        .map(|stage| CleanStageData {
            label: stage.label.as_str().into(),
            state: match stage.state {
                StageState::Done => 0,
                StageState::Now => 1,
                StageState::Later => 2,
            },
            detail: stage.detail.as_str().into(),
        })
        .collect();
    bridge.set_stages(ModelRc::new(VecModel::from(stages)));
    bridge.set_percent(running.percent.into());
    bridge.set_indeterminate(running.indeterminate);
    bridge.set_summary(running.summary.as_str().into());
    bridge.set_hint(running.hint.as_str().into());
}
