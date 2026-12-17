//! The Cleaner screen as a state: what was found, what is ticked, which card is open and what runs (WBS 8.5, decision
//! 0022). It words every card from those. No Slint, no threads, no I/O: each press answers with the work to do.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tidewise_core::app_caches::{AppCache, AppCaches, CacheHomeRefusal};
use tidewise_core::cache_tiers::{Tier, Why};
use tidewise_core::delete::Why as Why_;
use tidewise_core::trash::Trash;
use tidewise_core::walk::Counted;
use tidewise_helper_protocol::{Action, ErrorKind, JournalAge, Notice, Outcome, TrimJournal};
use tidewise_journal::{Age, CantRead, Content, Journal, TrimPlan};
use tidewise_pacman::{CacheRefusal, KeepCount, Ticked, parse_cache_name, vercmp};

use crate::clean_run::{CleanEnd, CleanNews, CleanPlanned};
use crate::clean_scan::{NameInTwoFolders, PackageScan, PackagesBlocked, trim_plan};
use crate::clean_view::{
    CardView, Choice, Group, GroupView, LookView, Overview, Press, Row, Running, Section, Stage,
    StageState, View, count, counted, day_month, day_of,
};
use crate::failure_words::{CANNOT_PROTECT_JOB, NO_POLKIT_AGENT, NOT_AUTHORISED, locked_words};
use crate::helper_request::{clean_request, trim_request};
use crate::helper_run::JobEnd;
use crate::job::{Closing, Job};
use crate::reattach::{LockAge, Reattached};
use crate::size_text::format_size;
use crate::{clean_words, remove_view, trim_words};

const PROMPT_CLOSED: &str = "The password prompt was closed. Nothing was changed.";
const JOIN_JOURNAL_GROUP: &str = "sudo usermod -aG systemd-journal $USER";

/// What one look at the machine found.
#[derive(Debug)]
pub struct Findings {
    pub packages: Result<PackageScan, String>,
    pub caches: Result<AppCaches, CacheHomeRefusal>,
    pub trash: Trash,
    pub journal: Result<Journal, CantRead>,
    pub now_us: u64,
    /// The home folder, to write paths as "~/…".
    pub home: PathBuf,
}

/// What the window must do next.
#[derive(Debug)]
pub enum Work {
    Scan(u64),
    Run(u64, Box<CleanPlanned>),
    OpenApps,
}

/// A card opened from the overview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Caches,
    Review,
    Trash,
    Logs,
}

/// What a run was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Clean,
    Trash,
    Logs,
}

/// A run in progress, with what was confirmed.
struct Run {
    number: u64,
    kind: Kind,
    job: Job,
    /// Package files or journal files confirmed.
    files: u64,
    planned_bytes: u64,
    /// The cache folders confirmed, and the files in them.
    folders: Vec<OsString>,
    cache_files: u64,
    cache_done: u64,
    percent: u8,
}

#[derive(Default)]
enum State {
    #[default]
    Start,
    Scanning {
        number: u64,
        then: Page,
    },
    Page {
        page: Page,
        note: String,
    },
    Running(Box<Run>),
    Result(Box<CardView>),
    /// A clean or a trim this app did not start.
    Found(Box<Reattached>),
}

pub struct CleanModel {
    findings: Option<Findings>,
    state: State,
    numbers: u64,
    old_versions: bool,
    removed_apps: bool,
    app_caches: bool,
    /// Cache folders the person ticked or unticked, by name.
    rows: HashMap<OsString, bool>,
    keep: KeepCount,
    age: usize,
    /// The page of the last run, to go back to.
    again: Page,
    /// A helper job ended since the last look.
    stale: bool,
}

impl Default for CleanModel {
    fn default() -> Self {
        Self {
            findings: None,
            state: State::Start,
            numbers: 0,
            old_versions: true,
            removed_apps: true,
            app_caches: true,
            rows: HashMap::new(),
            keep: KeepCount::default(),
            // Two weeks, as on the board.
            age: 1,
            again: Page::Overview,
            stale: false,
        }
    }
}

const AGES: [(Age, JournalAge, &str); 3] = [
    (Age::OneWeek, JournalAge::OneWeek, "1 week"),
    (Age::TwoWeeks, JournalAge::TwoWeeks, "2 weeks"),
    (Age::OneMonth, JournalAge::OneMonth, "1 month"),
];

/// The age the overview's row speaks of, and the picker's first choice.
const DEFAULT_AGE: Age = Age::TwoWeeks;
const DEFAULT_AGE_WORDS: &str = "older than 2 weeks";

/// The most app rows one group of a review lists; the technical details name every file.
const LISTED_APPS: usize = 200;

impl CleanModel {
    /// The screen is shown: look at the machine the first time, and again after a helper job. A result or a found
    /// job stays; its Back looks again.
    pub fn opened(&mut self) -> Option<Work> {
        let look = match self.state {
            State::Start => true,
            State::Page { .. } => self.stale,
            _ => false,
        };
        look.then(|| self.scan(Page::Overview))
    }

    fn next_number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    fn scan(&mut self, then: Page) -> Work {
        let number = self.next_number();
        self.stale = false;
        self.state = State::Scanning { number, then };
        Work::Scan(number)
    }

    /// A helper job is over: what was read may be old.
    pub fn job_finished(&mut self) {
        self.stale = true;
    }

    pub fn scanned(&mut self, number: u64, findings: Findings) {
        let State::Scanning {
            number: asked,
            then,
        } = self.state
        else {
            return;
        };
        if asked != number {
            return;
        }
        self.findings = Some(findings);
        self.state = State::Page {
            page: then,
            note: String::new(),
        };
    }

    pub fn toggle_group(&mut self, group: Group) {
        match group {
            Group::OldVersions => self.old_versions = !self.old_versions,
            Group::RemovedApps => self.removed_apps = !self.removed_apps,
            Group::AppCaches => {
                let on = self.app_caches && !self.ticked_folders().is_empty();
                self.app_caches = !on;
            }
        }
    }

    /// The "Keep" picker: 3, 2, 1.
    pub fn choose_keep(&mut self, index: usize) {
        let keep = 3usize
            .checked_sub(index)
            .and_then(|keep| KeepCount::new(keep as u8));
        if let Some(keep) = keep {
            self.keep = keep;
        }
    }

    /// The age picker of the old logs.
    pub fn choose_age(&mut self, index: usize) {
        if index < AGES.len() {
            self.age = index;
        }
    }

    /// A checkbox row of the app caches.
    pub fn toggle_row(&mut self, index: usize) {
        let Some((name, ticked, tickable)) = self
            .shown_rows()
            .get(index)
            .map(|row| (row.name.clone(), self.row_ticked(row), row.can_tick()))
        else {
            return;
        };
        if tickable {
            self.rows.insert(name, !ticked);
            self.app_caches = true;
        }
    }

    /// Shows the card of a clean or a trim this app did not start. `false`: the screen is busy with something asked
    /// for.
    pub fn show_reattached(&mut self, card: Reattached) -> bool {
        let free = matches!(
            self.state,
            State::Start
                | State::Scanning { .. }
                | State::Found(_)
                | State::Result(_)
                | State::Page {
                    page: Page::Overview,
                    ..
                }
        );
        if free {
            self.state = State::Found(Box::new(card));
        }
        free
    }

    pub fn reattached(&self) -> Option<&Reattached> {
        match &self.state {
            State::Found(card) => Some(card),
            _ => None,
        }
    }

    /// Takes the found card off the screen; the next open looks again.
    pub fn clear_reattached(&mut self) {
        if self.reattached().is_some() {
            self.state = State::Start;
        }
    }

    /// What closing the window would do to the running clean.
    pub fn closing(&self) -> Option<Closing> {
        let State::Running(run) = &self.state else {
            return None;
        };
        let helper_only =
            run.kind == Kind::Logs || run.kind == Kind::Clean && run.folders.is_empty();
        Some(if helper_only {
            Closing::Helper
        } else {
            Closing::Own
        })
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Running(_))
    }

    pub fn press(&mut self, press: Press) -> Option<Work> {
        // A job that still runs cannot be left.
        let watched = self.reattached().is_some_and(Reattached::job_running);
        if self.running() || watched {
            return None;
        }
        match press {
            Press::Review => {
                if self.selected_bytes_and_files().1 > 0 {
                    self.open(Page::Review);
                }
                None
            }
            Press::ShowCaches => {
                self.open(Page::Caches);
                None
            }
            Press::TrashReview => {
                self.open(Page::Trash);
                None
            }
            Press::LogsReview => {
                self.open(Page::Logs);
                None
            }
            Press::OpenApps => Some(Work::OpenApps),
            Press::ScanAgain => self.findings.is_some().then(|| self.scan(Page::Overview)),
            Press::Confirm => self.confirm(),
            Press::Back => match self.state {
                State::Result(_) | State::Found(_) => Some(self.scan(Page::Overview)),
                _ => {
                    self.open(Page::Overview);
                    None
                }
            },
            Press::ReviewAgain => {
                let then = self.again;
                Some(self.scan(then))
            }
            Press::BackToCleanUp => Some(self.scan(Page::Overview)),
        }
    }

    fn open(&mut self, page: Page) {
        if self.findings.is_some() && !matches!(self.state, State::Scanning { .. }) {
            self.state = State::Page {
                page,
                note: String::new(),
            };
        }
    }

    // What is ticked.

    fn ticked(&self) -> Ticked {
        Ticked {
            old_versions: self.old_versions,
            removed_apps: self.removed_apps,
        }
    }

    fn packages(&self) -> Option<&PackageScan> {
        let packages = self.findings.as_ref()?.packages.as_ref().ok()?;
        packages.blocked.is_none().then_some(packages)
    }

    fn caches(&self) -> Option<&AppCaches> {
        self.findings.as_ref()?.caches.as_ref().ok()
    }

    fn row_ticked(&self, row: &AppCache) -> bool {
        row.can_tick() && *self.rows.get(&row.name).unwrap_or(&row.ticked_by_default())
    }

    /// The offered folders in the order the card shows them: ticked by default first, then the biggest.
    fn shown_rows(&self) -> Vec<&AppCache> {
        let mut rows: Vec<&AppCache> = self
            .caches()
            .map(|caches| caches.rows.iter().filter(|row| row.offered()).collect())
            .unwrap_or_default();
        rows.sort_by_key(|row| {
            (
                !row.ticked_by_default(),
                std::cmp::Reverse(row.measured.disk_bytes),
                row.name.clone(),
            )
        });
        rows
    }

    fn ticked_folders(&self) -> Vec<&AppCache> {
        self.shown_rows()
            .into_iter()
            .filter(|row| self.row_ticked(row))
            .collect()
    }

    fn cache_selection(&self) -> Vec<&AppCache> {
        if self.app_caches {
            self.ticked_folders()
        } else {
            Vec::new()
        }
    }

    /// The bytes and the number of files the ticks cover.
    fn selected_bytes_and_files(&self) -> (u64, u64) {
        let (mut bytes, mut files) = (0u64, 0u64);
        if let Some(packages) = self.packages() {
            let sizes = packages.sizes();
            let plan = packages.plan(self.keep, self.ticked());
            for name in plan.old_versions.iter().chain(&plan.removed_apps) {
                bytes += sizes.get(name).copied().unwrap_or(0);
                files += 1;
            }
        }
        for row in self.cache_selection() {
            bytes += row.measured.disk_bytes;
            // A folder with nothing in it still goes.
            files += row.measured.files.max(1);
        }
        (bytes, files)
    }

    /// One package group alone, or as the ticks cap it: its bytes and names.
    fn package_group(&self, keep: KeepCount, old: bool) -> (u64, BTreeSet<String>) {
        let Some(packages) = self.packages() else {
            return (0, BTreeSet::new());
        };
        let ticked = self.ticked();
        let this_is_ticked = if old {
            ticked.old_versions
        } else {
            ticked.removed_apps
        };
        let ticks = if this_is_ticked {
            ticked
        } else {
            Ticked {
                old_versions: old,
                removed_apps: !old,
            }
        };
        let plan = packages.plan(keep, ticks);
        let names = if old {
            plan.old_versions
        } else {
            plan.removed_apps
        };
        let sizes = packages.sizes();
        let bytes = names.iter().filter_map(|name| sizes.get(name)).sum();
        (bytes, names)
    }

    // Views.

    pub fn view(&self) -> View {
        match &self.state {
            State::Start | State::Scanning { .. } => View::Scanning,
            State::Running(run) => View::Running(running_view(run)),
            State::Result(card) => View::Card((**card).clone()),
            State::Found(card) => found_view(card),
            State::Page { page, note } => {
                let Some(findings) = &self.findings else {
                    return View::Scanning;
                };
                let mut card = match page {
                    Page::Overview => return View::Overview(self.overview(findings)),
                    Page::Caches => self.caches_card(findings),
                    Page::Review => self.review_card(findings),
                    Page::Trash => trash_review(findings),
                    Page::Logs => self.logs_card(findings),
                };
                card.note.clone_from(note);
                View::Card(card)
            }
        }
    }

    fn overview(&self, findings: &Findings) -> Overview {
        let (bytes, files) = self.selected_bytes_and_files();
        let mut shown = Overview {
            selected: format_size(bytes),
            review: if files > 0 {
                format!("Review {}…", format_size(bytes))
            } else {
                String::new()
            },
            ..Overview::default()
        };
        match &findings.packages {
            Err(reason) => {
                shown.refusal = Some((
                    "Tidewise can't read your package list".to_string(),
                    "The two package groups are left out. App caches and the Trash still work."
                        .to_string(),
                ));
                shown.refusal_technical = vec![reason.clone()];
            }
            Ok(packages) => {
                (shown.refusal, shown.refusal_technical) = package_refusal(packages);
                for (folder, why) in &packages.skipped {
                    if shown.refusal.is_none() {
                        shown.skipped.push(format!(
                            "Skipped {}: {}.",
                            folder.display(),
                            folder_refusal(*why)
                        ));
                    }
                }
            }
        }
        match &findings.caches {
            Err(refusal) => shown.skipped.push(format!(
                "App caches are left out: {}.",
                cache_refusal(*refusal)
            )),
            Ok(caches) => {
                for row in caches.rows.iter().filter(|row| row.others_can_write) {
                    shown.skipped.push(format!(
                        "Skipped {}: others can write to it.",
                        row.name.to_string_lossy()
                    ));
                }
            }
        }
        shown.groups = self.groups();
        if let Some(packages) = self.packages() {
            let waiting = packages.plan(self.keep, self.ticked()).waiting;
            if waiting > 0 {
                shown.waiting = format!(
                    "The next {} are offered after this clean.",
                    counted(waiting as u64, "file", "files")
                );
            }
        }
        if shown.groups.is_empty() && shown.refusal.is_none() {
            shown.empty = Some((
                "Nothing to clean right now".to_string(),
                format!(
                    "No old package versions to remove with keep {}, no installers of uninstalled apps, and the app \
                     caches Tidewise knows are small.",
                    self.keep.get()
                ),
            ));
        }
        shown.look = look_rows(findings);
        shown
    }

    fn groups(&self) -> Vec<GroupView> {
        let mut groups = Vec::new();
        // Offered when keeping one version would free something, so that the picker can be changed.
        if !self.package_group(one_version(), true).1.is_empty() {
            let (bytes, _) = self.package_group(self.keep, true);
            let picker = (1..=3)
                .rev()
                .filter_map(KeepCount::new)
                .map(|keep| Choice {
                    label: keep.get().to_string(),
                    size: format_size(self.package_group(keep, true).0),
                })
                .collect();
            groups.push(GroupView {
                id: Group::OldVersions,
                checked: self.old_versions,
                size: format_size(bytes),
                title: "Old package versions".to_string(),
                password: true,
                detail: "Installers pacman already used. The newest of each app are kept so you can go back to an \
                         earlier version, and so is the version you have installed."
                    .to_string(),
                picker,
                picker_current: usize::from(3 - self.keep.get()),
                link: String::new(),
            });
        }
        let (bytes, names) = self.package_group(self.keep, false);
        if !names.is_empty() {
            let apps = by_app(&names, &HashMap::new()).len() as u64;
            groups.push(GroupView {
                id: Group::RemovedApps,
                checked: self.removed_apps,
                size: format_size(bytes),
                title: "Installers of apps you uninstalled".to_string(),
                password: true,
                detail: format!(
                    "{}. To install one of them again, it is downloaded again.",
                    counted(apps, "app", "apps")
                ),
                picker: Vec::new(),
                picker_current: 0,
                link: String::new(),
            });
        }
        let offered = self.shown_rows();
        if offered.iter().any(|row| row.measured.disk_bytes > 0) {
            let ticked = self.cache_selection();
            let bytes = ticked.iter().map(|row| row.measured.disk_bytes).sum();
            let folders = offered.len() as u64;
            groups.push(GroupView {
                id: Group::AppCaches,
                checked: !ticked.is_empty(),
                size: format_size(bytes),
                title: "App caches".to_string(),
                password: false,
                detail: format!(
                    "Thumbnails, shader and web caches. Apps make them again as you use them. {} of {} {} ticked.",
                    count(ticked.len() as u64),
                    counted(folders, "folder", "folders"),
                    if ticked.len() == 1 { "is" } else { "are" }
                ),
                picker: Vec::new(),
                picker_current: 0,
                link: format!("Show {}", counted(folders, "folder", "folders")),
            });
        }
        groups
    }

    fn caches_card(&self, findings: &Findings) -> CardView {
        let mut card = CardView {
            title: "App caches".to_string(),
            body: vec![
                "Each folder in ~/.cache. Ticked ones rebuild by themselves; the rest are up to you."
                    .to_string(),
            ],
            secondary: Some((Press::Back, "Back".to_string())),
            ..CardView::default()
        };
        let rows = self
            .shown_rows()
            .into_iter()
            .map(|row| self.cache_row(row))
            .collect();
        card.sections = vec![Section {
            heading: String::new(),
            rows,
        }];
        let Ok(caches) = &findings.caches else {
            return card;
        };
        let kept: Vec<String> = caches
            .rows
            .iter()
            .filter(|row| !row.offered())
            .map(|row| row.name.to_string_lossy().into_owned())
            .collect();
        if !kept.is_empty() {
            card.inset = vec![format!(
                "Kept, not offered: {} {} sign-ins or keys.",
                kept.join(", "),
                if kept.len() == 1 { "holds" } else { "hold" }
            )];
        }
        if caches.loose_files > 0 {
            card.after = vec![format!(
                "Not looked at: {} in ~/.cache ({}).",
                counted(caches.loose_files, "loose file", "loose files"),
                format_size(caches.loose_bytes)
            )];
        }
        card
    }

    fn cache_row(&self, row: &AppCache) -> Row {
        let detail = if !row.in_use.is_empty() {
            format!(
                "In use by {}. Close it, then press Scan again.",
                row.in_use.join(", ")
            )
        } else if row.others_can_write {
            "Others can write to this folder, so Tidewise leaves it alone.".to_string()
        } else {
            match row.tier {
                Tier::Costly => format!("Needs a download to rebuild: {}.", cost(row.why)),
                Tier::Unknown => "Tidewise doesn't know this folder.".to_string(),
                Tier::Rebuilds | Tier::Sensitive => String::new(),
            }
        };
        Row {
            title: row.name.to_string_lossy().into_owned(),
            detail,
            meta: counted_size(row.size()),
            chip: if row.in_use.is_empty() {
                String::new()
            } else {
                "In use".to_string()
            },
            check: row.can_tick().then(|| self.row_ticked(row)),
        }
    }

    fn review_card(&self, findings: &Findings) -> CardView {
        let (bytes, _) = self.selected_bytes_and_files();
        let mut card = CardView {
            title: format!("Remove {} for good?", format_size(bytes)),
            body: vec![
                "These are deleted, not moved to Trash. Caches come back as apps need them; your own files are not \
                 touched."
                    .to_string(),
            ],
            primary: Some((Press::Confirm, format!("Remove {}", format_size(bytes)))),
            danger: true,
            secondary: Some((Press::Back, "Back".to_string())),
            ..CardView::default()
        };
        if let Some(packages) = self.packages() {
            let plan = packages.plan(self.keep, self.ticked());
            let sizes = packages.sizes();
            let groups = [(true, &plan.old_versions), (false, &plan.removed_apps)];
            for (old, names) in groups {
                if names.is_empty() {
                    continue;
                }
                let mut apps = by_app(names, &sizes);
                let files = counted(names.len() as u64, "file", "files");
                let heading = if old {
                    format!(
                        "Old package versions · keep {} · {}, {files}",
                        self.keep.get(),
                        counted(apps.len() as u64, "app", "apps")
                    )
                } else {
                    format!("Installers of apps you uninstalled · {files}")
                };
                let more = apps.len().saturating_sub(LISTED_APPS);
                apps.truncate(LISTED_APPS);
                let mut rows: Vec<Row> = apps
                    .into_iter()
                    .map(|app| Row {
                        title: app.name,
                        detail: app.versions.join(" · "),
                        meta: format_size(app.bytes),
                        ..Row::default()
                    })
                    .collect();
                if more > 0 {
                    rows.push(Row {
                        title: format!("… {} more", counted(more as u64, "app", "apps")),
                        ..Row::default()
                    });
                }
                card.sections.push(Section { heading, rows });
            }
            if !plan.old_versions.is_empty() || !plan.removed_apps.is_empty() {
                card.after = vec![
                    "You'll be asked for your password once, for the package files.".to_string(),
                ];
                card.technical.extend(
                    packages
                        .folders()
                        .iter()
                        .map(|folder| format!("In {}, each with its .sig:", folder.display())),
                );
                card.technical
                    .extend(plan.old_versions.iter().chain(&plan.removed_apps).cloned());
            }
        }
        let folders = self.cache_selection();
        if !folders.is_empty() {
            let files = folders.iter().map(|row| row.measured.files).sum();
            card.sections.push(Section {
                heading: format!(
                    "App caches · {}, about {}",
                    counted(folders.len() as u64, "folder", "folders"),
                    counted(files, "file", "files")
                ),
                rows: folders
                    .iter()
                    .map(|row| Row {
                        title: row.name.to_string_lossy().into_owned(),
                        meta: counted_size(row.size()),
                        ..Row::default()
                    })
                    .collect(),
            });
            if let Ok(caches) = &findings.caches {
                card.technical.extend(
                    folders
                        .iter()
                        .map(|row| caches.folder.join(&row.name).display().to_string()),
                );
            }
        }
        card
    }

    fn trim(&self, findings: &Findings, age: usize) -> Option<Result<TrimPlan, NameInTwoFolders>> {
        let journal = findings.journal.as_ref().ok()?;
        let &(age, _, _) = AGES.get(age)?;
        Some(trim_plan(journal, age, findings.now_us))
    }

    fn logs_card(&self, findings: &Findings) -> CardView {
        let back = Some((Press::Back, "Back".to_string()));
        let plain = |title: &str, body: &str| CardView {
            title: title.to_string(),
            body: vec![body.to_string()],
            secondary: back.clone(),
            ..CardView::default()
        };
        let journal = match &findings.journal {
            Ok(journal) => journal,
            Err(CantRead::Permission) => {
                let mut card = plain(
                    "Can't read the journal's dates",
                    "Your account isn't in a group that may read the system journal, so Tidewise can't show what \
                     would go. Nothing can be removed from here.",
                );
                card.after = vec!["To allow it, run this, then sign out and in again:".to_string()];
                card.commands = vec![JOIN_JOURNAL_GROUP.to_string()];
                return card;
            }
            // As the helper's `journal_unreadable`: a journalctl that said nothing tells nothing about a file.
            Err(reason @ (CantRead::TimedOut | CantRead::Killed)) => {
                let mut card = plain(
                    "One old log file can't be read",
                    "Tidewise can't tell what it holds, so nothing can be removed until it's gone or readable.",
                );
                card.technical = vec![format!("{reason:?}")];
                return card;
            }
            Err(reason) => {
                let mut card = plain(
                    "Can't read the journal",
                    "Tidewise can't tell what the journal holds, so nothing can be removed from here.",
                );
                card.technical = vec![format!("{reason:?}")];
                return card;
            }
        };
        let mut card = plain(
            "Remove old system logs?",
            "The journal is the system's record of what happened: errors, start-ups, what each service did. Older \
             entries help when you look into a problem from back then.",
        );
        let all: u64 = journal.files.iter().map(|file| file.disk_bytes).sum();
        card.body.push(format!(
            "The journal takes {} on this computer.",
            format_size(all)
        ));
        card.picker_label = "Remove entries older than".to_string();
        card.picker_current = self.age;
        card.picker = AGES
            .iter()
            .enumerate()
            .map(|(index, (_, _, label))| Choice {
                label: (*label).to_string(),
                size: match self.trim(findings, index) {
                    Some(Ok(plan)) if !plan.files.is_empty() => format_size(plan.total_disk_bytes),
                    _ => "none".to_string(),
                },
            })
            .collect();
        card.after = vec![
            "Logs are stored in files that cover several days and are removed whole, so a little more is kept than \
             you asked for. The files being written now are never touched."
                .to_string(),
        ];
        // Damaged files are never listed to the helper, which leaves them too.
        let damaged = journal
            .files
            .iter()
            .filter(|file| matches!(file.content, Content::Damaged { .. }))
            .count() as u64;
        if damaged > 0 {
            card.after.push(format!(
                "{} left alone.",
                counted(damaged, "damaged log file is", "damaged log files are")
            ));
        }
        card.inset = vec![
            "To keep the journal small for good, set SystemMaxUse= in /etc/systemd/journald.conf. Tidewise doesn't \
             change that file."
                .to_string(),
        ];
        let plan = match self.trim(findings, self.age) {
            Some(Ok(plan)) => plan,
            _ => {
                card.after.push(
                    "A log file is in both journal folders, so Tidewise can't remove any of this age.".to_string(),
                );
                return card;
            }
        };
        if plan.files.is_empty() {
            return card;
        }
        let mut rows = vec![Row {
            title: "Removed".to_string(),
            detail: counted(plan.files.len() as u64, "file", "files"),
            meta: format_size(plan.total_disk_bytes),
            ..Row::default()
        }];
        if let Some(span) = plan.removed {
            rows.push(Row {
                title: "Entries that go".to_string(),
                detail: format!("{} – {}", day_of(span.from_us), day_of(span.to_us)),
                ..Row::default()
            });
        }
        if let Some(span) = plan.kept {
            rows.push(Row {
                title: "Kept".to_string(),
                detail: format!("from {}", day_of(span.from_us)),
                meta: format_size(all.saturating_sub(plan.total_disk_bytes)),
                ..Row::default()
            });
        }
        card.sections = vec![Section {
            heading: String::new(),
            rows,
        }];
        card.after
            .push("You'll be asked for your password.".to_string());
        card.technical = plan
            .files
            .iter()
            .map(|file| file.path.display().to_string())
            .collect();
        card.primary = Some((
            Press::Confirm,
            format!("Remove {} of logs", format_size(plan.total_disk_bytes)),
        ));
        card.danger = true;
        card
    }

    // Running.

    fn confirm(&mut self) -> Option<Work> {
        let State::Page { page, .. } = &self.state else {
            return None;
        };
        let (page, findings) = (*page, self.findings.as_ref()?);
        let mut planned = CleanPlanned::default();
        let number = self.numbers + 1;
        let mut run = Run {
            number,
            kind: Kind::Clean,
            job: Job::new(number),
            files: 0,
            planned_bytes: 0,
            folders: Vec::new(),
            cache_files: 0,
            cache_done: 0,
            percent: 0,
        };
        let request = match page {
            Page::Review => {
                let mut request = None;
                if let Some(packages) = self.packages()
                    && let Some((clean, _)) = packages.request(self.keep, self.ticked())
                {
                    run.files = (clean.old_versions.len() + clean.removed_apps.len()) as u64;
                    planned.measured.extend(packages.folders().iter().cloned());
                    request = Some(clean_request(clean));
                }
                let folders = self.cache_selection();
                if let Some(caches) = self.caches()
                    && !folders.is_empty()
                {
                    run.cache_files = folders.iter().map(|row| row.measured.files).sum();
                    run.folders = folders.iter().map(|row| row.name.clone()).collect();
                    planned.measured.push(caches.folder.clone());
                    planned.caches = Some((caches.clone(), run.folders.clone()));
                }
                if request.is_none() && planned.caches.is_none() {
                    return None;
                }
                request
            }
            Page::Trash => {
                if findings.trash.items.is_empty() {
                    return None;
                }
                run.kind = Kind::Trash;
                run.files = findings.trash.items.len() as u64;
                planned.measured = findings
                    .trash
                    .folders
                    .iter()
                    .map(|folder| folder.path.clone())
                    .collect();
                planned.trash = Some(findings.trash.clone());
                None
            }
            Page::Logs => {
                let card = self.logs_card(findings);
                if !card.danger {
                    return None;
                }
                let plan = self.trim(findings, self.age)?.ok()?;
                run.kind = Kind::Logs;
                run.files = plan.files.len() as u64;
                run.planned_bytes = plan.total_disk_bytes;
                let files = plan
                    .files
                    .iter()
                    .filter_map(|file| file.path.file_name()?.to_str().map(str::to_string))
                    .collect();
                planned.measured = plan
                    .files
                    .iter()
                    .filter_map(|file| file.path.parent().map(Path::to_path_buf))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let &(_, age, _) = AGES.get(self.age)?;
                Some(trim_request(TrimJournal { age, files }))
            }
            Page::Overview | Page::Caches => return None,
        };
        match request {
            Some(Ok(request)) => planned.helper = Some(request),
            Some(Err(error)) => {
                self.state = State::Result(Box::new(not_sent(format!("{error:?}"))));
                return None;
            }
            None => {}
        }
        self.numbers = number;
        self.again = page;
        self.state = State::Running(Box::new(run));
        Some(Work::Run(number, Box::new(planned)))
    }

    pub fn run_news(&mut self, number: u64, news: CleanNews) {
        let State::Running(run) = &mut self.state else {
            return;
        };
        if run.number != number {
            return;
        }
        match news {
            CleanNews::Helper(event) => run.job.event(event),
            CleanNews::Cache(at) => run.cache_done = run.cache_done.max(at.files),
            CleanNews::Trash(at) => run.cache_done = run.cache_done.max(at.files),
            CleanNews::Done(end) => return self.done(*end),
        }
        run.percent = run.percent.max(percent_of(run));
    }

    fn done(&mut self, end: CleanEnd) {
        let State::Running(run) = std::mem::take(&mut self.state) else {
            return;
        };
        if let Some((JobEnd::PromptClosed, _)) = end.helper {
            self.state = State::Page {
                page: self.again,
                note: PROMPT_CLOSED.to_string(),
            };
            return;
        }
        let card = match &end.helper {
            Some((JobEnd::Finished(Outcome::Ok), _)) | None => match run.kind {
                Kind::Clean => clean_done(&run, &end),
                Kind::Trash => trash_done(self.findings.as_ref(), &end),
                Kind::Logs => logs_done(&run, &end),
            },
            Some((job_end, lock)) => helper_failed(&run, job_end, *lock),
        };
        self.state = State::Result(Box::new(card));
    }
}

fn one_version() -> KeepCount {
    KeepCount::new(1).unwrap_or_default()
}

/// The package files of one app in a group.
struct App {
    name: String,
    versions: Vec<String>,
    bytes: u64,
}

/// The file names of a group, by app, the oldest version first.
fn by_app(names: &BTreeSet<String>, sizes: &HashMap<String, u64>) -> Vec<App> {
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    for file in names {
        let (name, version) = parse_cache_name(file).map_or_else(
            |_| (file.clone(), String::new()),
            |parsed| (parsed.name, parsed.version),
        );
        let app = apps.entry(name.clone()).or_insert_with(|| App {
            name,
            versions: Vec::new(),
            bytes: 0,
        });
        app.bytes += sizes.get(file).copied().unwrap_or(0);
        if !app.versions.contains(&version) {
            app.versions.push(version);
        }
    }
    apps.into_values()
        .map(|mut app| {
            app.versions.sort_by(|a, b| vercmp(a, b));
            app
        })
        .collect()
}

fn counted_size(size: Counted) -> String {
    match size {
        Counted::Whole(bytes) => format_size(bytes),
        Counted::AtLeast(bytes) => format!("at least {}, not fully counted", format_size(bytes)),
    }
}

/// Why a costly folder needs a download.
fn cost(why: Why) -> &'static str {
    match why {
        Why::BuiltPackages => "built packages and their sources",
        Why::DownloadedModels => "downloaded models",
        Why::DownloadedBrowsers => "downloaded browsers",
        Why::LauncherCode => "code a game launcher runs",
        _ => "what it holds was downloaded",
    }
}

fn folder_refusal(why: CacheRefusal) -> &'static str {
    match why {
        CacheRefusal::IsALink => "it is a link",
        CacheRefusal::NotAFolder => "it is not a folder",
        CacheRefusal::NotRootsAlone => "it is not root's alone",
        CacheRefusal::HoldsRepository => "it holds a repository",
        CacheRefusal::Unreadable(_) => "it can't be read",
    }
}

fn cache_refusal(why: CacheHomeRefusal) -> &'static str {
    match why {
        CacheHomeRefusal::IsALink => "~/.cache is a link",
        CacheHomeRefusal::NotAFolder => "~/.cache is not a folder",
        CacheHomeRefusal::NotYours => "the cache folder isn't yours",
        CacheHomeRefusal::OthersCanWrite => "others can write to the cache folder",
        CacheHomeRefusal::Changed => "the cache folder changed since the scan",
        CacheHomeRefusal::HoldsYourFiles => {
            "your cache folder is set to a place that holds your own files"
        }
        CacheHomeRefusal::ProcessesUnknown => "Tidewise can't tell which apps are running",
        CacheHomeRefusal::Unreadable(_) => "the cache folder can't be read",
    }
}

type Refusal = (Option<(String, String)>, Vec<String>);

/// Why the package rows are left out as a whole, if they are.
fn package_refusal(packages: &PackageScan) -> Refusal {
    const REST: &str = "App caches and the Trash still work.";
    match &packages.blocked {
        Some(PackagesBlocked::UnreadableFolder(folder)) => {
            return (
                Some((
                    "Tidewise can't look in your package cache".to_string(),
                    format!(
                        "One of the folders pacman keeps installers in can't be read, so the two package groups are \
                         left out. {REST}"
                    ),
                )),
                vec![folder.display().to_string()],
            );
        }
        Some(PackagesBlocked::MovedDatabase(path)) => {
            return (
                Some((
                    "Your package database is in another place".to_string(),
                    format!(
                        "Tidewise only cleans where pacman's database is in its usual folder, so the two package \
                         groups are left out. {REST}"
                    ),
                )),
                vec![format!("DBPath = {path}")],
            );
        }
        None => {}
    }
    let link = packages
        .skipped
        .iter()
        .find(|(_, why)| *why == CacheRefusal::IsALink);
    match link {
        Some((folder, _)) if packages.folders().is_empty() => {
            let target = std::fs::read_link(folder)
                .map(|target| format!(" -> {}", target.display()))
                .unwrap_or_default();
            (
                Some((
                    "Your package cache is a link".to_string(),
                    format!(
                        "The folder pacman keeps installers in points somewhere else. Tidewise doesn't clean through \
                         a link, so the two package groups are left out. {REST}"
                    ),
                )),
                vec![format!("{}{target}", folder.display())],
            )
        }
        _ => (None, Vec::new()),
    }
}

/// "~/VMs" for a folder in the home folder.
fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn trash_bytes(trash: &Trash) -> u64 {
    trash
        .items
        .iter()
        .map(|item| item.measured.disk_bytes)
        .sum()
}

fn look_rows(findings: &Findings) -> Vec<LookView> {
    let mut look = Vec::new();
    let trash = &findings.trash;
    if !trash.items.is_empty() {
        let oldest = trash
            .items
            .iter()
            .filter_map(|item| item.deleted)
            .min_by_key(|at| (at.year, at.month, at.day))
            .map(|at| day_month(at.day.into(), at.month.into()));
        let items = counted(trash.items.len() as u64, "item", "items");
        let from = oldest.map_or_else(String::new, |day| format!(", the oldest from {day}"));
        look.push(LookView {
            press: Press::TrashReview,
            size: format_size(trash_bytes(trash)),
            size_note: String::new(),
            title: "Trash".to_string(),
            detail: format!(
                "{items} you deleted{from}. Emptying it deletes your own files for good."
            ),
            button: "Review…".to_string(),
        });
    }
    let logs = match &findings.journal {
        Ok(journal) if journal.files.is_empty() => None,
        Ok(journal) => {
            let first = journal
                .files
                .iter()
                .filter_map(|file| match file.content {
                    Content::Archived { head_us, .. } | Content::Active { head_us, .. } => {
                        Some(head_us)
                    }
                    Content::Damaged { .. } => None,
                })
                .min();
            let (size, note) = match trim_plan(journal, DEFAULT_AGE, findings.now_us) {
                Ok(plan) if plan.files.is_empty() => ("none".to_string(), DEFAULT_AGE_WORDS),
                Ok(plan) => (format_size(plan.total_disk_bytes), DEFAULT_AGE_WORDS),
                Err(_) => ("—".to_string(), ""),
            };
            let since =
                first.map_or_else(String::new, |us| format!(", from {} to today", day_of(us)));
            Some((
                size,
                note,
                format!("The system's record of what happened{since}."),
            ))
        }
        Err(_) => Some((
            "—".to_string(),
            "",
            "The system's record of what happened. Tidewise can't read its dates.".to_string(),
        )),
    };
    if let Some((size, note, detail)) = logs {
        look.push(LookView {
            press: Press::LogsReview,
            size,
            size_note: note.to_string(),
            title: "Old system logs".to_string(),
            detail,
            button: "Review…".to_string(),
        });
    }
    look.push(LookView {
        press: Press::OpenApps,
        size: "—".to_string(),
        size_note: String::new(),
        title: "Apps you don't need".to_string(),
        detail: "Dependencies nothing uses any more. They are in Apps → Not needed.".to_string(),
        button: "Open in Apps".to_string(),
    });
    look
}

fn trash_review(findings: &Findings) -> CardView {
    let trash = &findings.trash;
    let items = trash.items.len() as u64;
    let inside = trash
        .items
        .iter()
        .map(|item| item.measured.files + item.measured.folders)
        .sum();
    let rows = trash
        .items
        .iter()
        .map(|item| {
            let from = item
                .original
                .as_deref()
                .and_then(Path::parent)
                .map(|folder| format!("from {}", short(folder, &findings.home)));
            let when = item
                .deleted
                .map(|at| format!("deleted {}", day_month(at.day.into(), at.month.into())));
            let origin = match (from, when) {
                (Some(from), Some(when)) => format!("{from} · {when}"),
                (Some(only), None) | (None, Some(only)) => only,
                (None, None) => "Origin unknown".to_string(),
            };
            let held = item.measured.files + item.measured.folders;
            let size = counted_size(item.size());
            Row {
                title: item.name().to_string_lossy().into_owned(),
                detail: origin,
                meta: if held > 1 {
                    format!("{} inside · {size}", count(held))
                } else {
                    size
                },
                ..Row::default()
            }
        })
        .collect();
    let plural = if items == 1 { "item" } else { "items" };
    let mut card = CardView {
        title: "Empty the Trash?".to_string(),
        body: vec![
            "These are files you deleted. Emptying the Trash deletes them for good; they can't be brought back."
                .to_string(),
        ],
        sections: vec![Section {
            heading: format!(
                "{} · {} inside · {}",
                counted(items, "item", "items"),
                counted(inside, "file and folder", "files and folders"),
                format_size(trash_bytes(trash))
            ),
            rows,
        }],
        secondary: Some((Press::Back, "Back".to_string())),
        ..CardView::default()
    };
    card.inset = trash
        .skipped
        .iter()
        .map(|skipped| {
            format!(
                "Not looked at: {}. Empty its Trash from your file manager.",
                skipped.path.display()
            )
        })
        .collect();
    card.technical = trash
        .info_without_item
        .iter()
        .map(|info| format!("Left-over record: {}", Path::new(info).display()))
        .collect();
    if items > 0 {
        card.primary = Some((
            Press::Confirm,
            format!("Delete {} {plural} for good", count(items)),
        ));
        card.danger = true;
    }
    card
}

fn running_view(run: &Run) -> Running {
    let removed = run
        .job
        .removed_files
        .iter()
        .filter(|name| !name.ends_with(".sig"))
        .count() as u64;
    let mut shown = Running {
        title: "Cleaning…".to_string(),
        percent: run.percent,
        hint: "You can keep using your computer.".to_string(),
        ..Running::default()
    };
    match run.kind {
        Kind::Trash => {
            shown.title = "Emptying the Trash…".to_string();
            shown.indeterminate = true;
            shown.summary = format!("{} removed", counted(run.cache_done, "file", "files"));
            shown.stages = vec![Stage {
                label: "Trash".to_string(),
                state: StageState::Now,
                detail: counted(run.files, "item", "items"),
            }];
        }
        Kind::Logs => {
            shown.indeterminate = true;
            shown.stages = vec![Stage {
                label: "Old system logs".to_string(),
                state: StageState::Now,
                detail: counted(run.files, "file", "files"),
            }];
        }
        Kind::Clean => {
            let done = removed + run.cache_done;
            let total = run.files + run.cache_files;
            shown.indeterminate = done == 0;
            shown.summary = format!("{} of {} removed", count(done.min(total)), count(total));
            let packages_done = run.cache_done > 0 || removed >= run.files;
            if run.files > 0 {
                shown.stages.push(Stage {
                    label: "Package files".to_string(),
                    state: if packages_done {
                        StageState::Done
                    } else {
                        StageState::Now
                    },
                    detail: format!("{} of {}", count(removed.min(run.files)), count(run.files)),
                });
            }
            if !run.folders.is_empty() {
                shown.stages.push(Stage {
                    label: "App caches".to_string(),
                    state: if run.files == 0 || packages_done {
                        StageState::Now
                    } else {
                        StageState::Later
                    },
                    detail: format!(
                        "{} of {}",
                        count(run.cache_done.min(run.cache_files)),
                        counted(run.cache_files, "file", "files")
                    ),
                });
            }
        }
    }
    shown
}

fn percent_of(run: &Run) -> u8 {
    let removed = run
        .job
        .removed_files
        .iter()
        .filter(|name| !name.ends_with(".sig"))
        .count() as u64;
    let total = (run.files + run.cache_files).max(1);
    let done = (removed + run.cache_done).min(total);
    u8::try_from(done * 100 / total).unwrap_or(100)
}

/// The card of a found job, in this screen's terms. A busy card belongs to Updates and never gets here.
fn found_view(card: &Reattached) -> View {
    match card {
        Reattached::Watching(watching) => {
            let job = if matches!(watching.action, Action::TrimJournal(_)) {
                trim_words::running_card(watching)
            } else {
                clean_words::running_card(watching)
            };
            View::Running(Running {
                title: job.title,
                indeterminate: true,
                summary: job.body,
                hint: job.hint,
                ..Running::default()
            })
        }
        Reattached::Over(over) => {
            let old = remove_view::over_card(over);
            let mut card = result(old.title);
            card.body = old.body;
            card.body.extend(old.notes);
            if !old.after.is_empty() {
                card.after = vec![old.after];
            }
            card.commands = old.commands;
            card.technical = old.technical;
            View::Card(card)
        }
        Reattached::Busy { .. } => View::Scanning,
    }
}

/// A result card: one button back.
fn result(title: String) -> CardView {
    CardView {
        title,
        primary: Some((Press::BackToCleanUp, "Back to Clean up".to_string())),
        ..CardView::default()
    }
}

fn not_sent(detail: String) -> CardView {
    let mut card = result("Tidewise couldn't clean up".to_string());
    card.body =
        vec!["Tidewise made a request its helper would refuse. Nothing was changed.".to_string()];
    card.technical = vec![detail];
    card
}

fn why_words(why: Why_) -> String {
    match why {
        Why_::OtherOwner => {
            "Owned by someone else, not you. Tidewise only removes what you own.".to_string()
        }
        Why_::OtherDevice => "On another drive. Tidewise doesn't follow it there.".to_string(),
        Why_::OthersCanWrite => "Others can write to it, so Tidewise left it alone.".to_string(),
        Why_::Changed => "Changed since you reviewed it. Left as it was.".to_string(),
        Why_::TooDeep => "Too many folders deep. Left as it was.".to_string(),
        Why_::NotOffered => "Not offered for removal. Left as it was.".to_string(),
        Why_::BadName => "Its name is one Tidewise won't act on.".to_string(),
        Why_::Failed(kind) => format!("Couldn't be removed: {kind}."),
    }
}

/// "n files, <size>." of what the helper said it removed.
fn removed_total(run: &Run) -> (u64, u64) {
    let names = run
        .job
        .removed_files
        .iter()
        .filter(|name| !name.ends_with(".sig"))
        .count() as u64;
    let bytes = run.job.freed.map_or(0, |freed| freed.bytes);
    (names, bytes)
}

fn helper_technical(run: &Run) -> Vec<String> {
    let skipped = run
        .job
        .skipped_folders
        .iter()
        .map(|folder| format!("Skipped {}: {:?}", folder.path, folder.reason));
    run.job
        .removed_files
        .iter()
        .cloned()
        .chain(skipped)
        .collect()
}

fn clean_done(run: &Run, end: &CleanEnd) -> CardView {
    let (package_files, package_bytes) = removed_total(run);
    let mut left: Vec<Row> = Vec::new();
    let mut things = 0u64;
    let (mut folders_done, mut cache_bytes, mut cache_files) = (0u64, 0u64, 0u64);
    let mut names = Vec::new();
    for notice in &run.job.notices {
        if let Notice::FilesLeft(number) | Notice::FilesStillThere(number) = notice {
            things += u64::from(*number);
            left.push(Row {
                title: "Package files".to_string(),
                detail: notice.plain_text(),
                ..Row::default()
            });
        }
    }
    match &end.caches {
        Some(Err(refusal)) => {
            things += 1;
            left.push(Row {
                title: "App caches".to_string(),
                detail: format!("Not touched: {}.", cache_refusal(*refusal)),
                ..Row::default()
            });
        }
        Some(Ok(folders)) => {
            for folder in folders {
                let name = folder.name.to_string_lossy().into_owned();
                if !folder.in_use.is_empty() {
                    things += 1;
                    left.push(Row {
                        title: name,
                        detail: format!(
                            "{} opened it before cleaning started. Left as it was.",
                            folder.in_use.join(", ")
                        ),
                        ..Row::default()
                    });
                    continue;
                }
                let deleted = &folder.deleted;
                cache_bytes += deleted.bytes;
                cache_files += deleted.files + deleted.links;
                if deleted.whole() {
                    folders_done += 1;
                    names.push(name);
                }
                things += deleted.left_total;
                left.extend(deleted.left.iter().map(|left| Row {
                    title: left.path.display().to_string(),
                    detail: why_words(left.why),
                    ..Row::default()
                }));
                let unnamed = deleted.left_total.saturating_sub(deleted.left.len() as u64);
                if unnamed > 0 {
                    left.push(Row {
                        title: format!("… {} more", count(unnamed)),
                        ..Row::default()
                    });
                }
            }
        }
        None => {}
    }
    let mut technical = helper_technical(run);
    technical.extend(
        names
            .iter()
            .map(|name| format!("Removed the folder {name}")),
    );
    technical.push(format!(
        "Counted file by file: {}",
        format_size(package_bytes + cache_bytes)
    ));
    let freed = format_size(end.freed);
    if things > 0 {
        let plural = if things == 1 { "thing" } else { "things" };
        let mut card = result(format!(
            "Clean-up finished, with {} {plural} left",
            count(things)
        ));
        card.sections = vec![Section {
            heading: String::new(),
            rows: left,
        }];
        card.after = vec![if package_files + cache_files + folders_done == 0 {
            "Nothing was removed.".to_string()
        } else {
            format!("Everything else on the list was removed: {freed} freed.")
        }];
        card.technical = technical;
        return card;
    }
    let mut card = result(format!("{freed} freed"));
    card.body = vec!["Clean-up finished".to_string()];
    let mut rows = Vec::new();
    if run.files > 0 {
        rows.push(Row {
            title: "Package files".to_string(),
            detail: format!("{} removed", count(package_files)),
            meta: format_size(package_bytes),
            ..Row::default()
        });
    }
    if !run.folders.is_empty() {
        rows.push(Row {
            title: "App caches".to_string(),
            detail: counted(folders_done, "folder", "folders"),
            meta: format_size(cache_bytes),
            ..Row::default()
        });
    }
    card.sections = vec![Section {
        heading: String::new(),
        rows,
    }];
    card.after = vec!["Measured again after cleaning.".to_string()];
    card.technical = technical;
    card
}

fn trash_done(findings: Option<&Findings>, end: &CleanEnd) -> CardView {
    let Some(emptied) = &end.trash else {
        return result("Nothing was deleted".to_string());
    };
    let total = emptied.items.len() as u64;
    let gone = emptied.items.iter().filter(|item| item.gone).count() as u64;
    let freed = format_size(end.freed);
    let nothing_went = gone == 0
        && emptied
            .items
            .iter()
            .all(|item| item.deleted.files + item.deleted.folders + item.deleted.links == 0);
    let all_changed = emptied.items.iter().all(|item| {
        item.deleted
            .left
            .iter()
            .all(|left| left.why == Why_::Changed)
    });
    if total > 0 && nothing_went && all_changed {
        let mut card = result("Your Trash changed since you reviewed it".to_string());
        card.body = vec!["Nothing was deleted.".to_string()];
        card.primary = Some((Press::ReviewAgain, "Review again".to_string()));
        card.secondary = Some((Press::BackToCleanUp, "Back to Clean up".to_string()));
        return card;
    }
    let mut technical: Vec<String> = emptied
        .info_removed
        .iter()
        .map(|info| format!("Removed the left-over record {}", Path::new(info).display()))
        .collect();
    if gone == total {
        let mut card = result(format!("{freed} freed"));
        card.body = vec!["The Trash is empty.".to_string()];
        card.technical = technical;
        return card;
    }
    let mut card = result(format!(
        "{} of {} deleted",
        count(gone),
        counted(total, "item", "items")
    ));
    for item in emptied.items.iter().filter(|item| !item.gone) {
        let name =
            findings
                .and_then(|findings| {
                    findings.trash.items.iter().find(|known| {
                        known.trash == item.trash && known.file_name == item.file_name
                    })
                })
                .map_or_else(
                    || item.file_name.to_string_lossy().into_owned(),
                    |known| known.name().to_string_lossy().into_owned(),
                );
        let deleted = &item.deleted;
        let reason = if deleted.not_yours > 0 {
            format!(
                "{} inside {} yours",
                counted(deleted.not_yours, "file", "files"),
                if deleted.not_yours == 1 {
                    "isn't"
                } else {
                    "aren't"
                }
            )
        } else {
            deleted.left.first().map_or_else(
                || "something inside is left".to_string(),
                |left| why_words(left.why),
            )
        };
        let reason = reason.trim_end_matches('.').to_string();
        card.body.push(format!(
            "{name} couldn't be deleted completely: {reason}. It stays in the Trash."
        ));
        technical.extend(
            deleted
                .left
                .iter()
                .map(|left| left.path.display().to_string()),
        );
    }
    card.body.push(if nothing_went {
        "Nothing was deleted.".to_string()
    } else {
        format!("{freed} freed.")
    });
    card.technical = technical;
    card
}

fn logs_done(run: &Run, end: &CleanEnd) -> CardView {
    let (files, bytes) = removed_total(run);
    let mut card = result("Old logs removed".to_string());
    if files == 0 {
        card.title = "Nothing was removed".to_string();
    } else {
        let size = if bytes > 0 { bytes } else { end.freed };
        card.body = vec![format!(
            "{}, {}.",
            counted(files, "file", "files"),
            format_size(size)
        )];
    }
    for notice in &run.job.notices {
        card.body.push(match notice {
            Notice::FilesAlreadyGone(_) => {
                "The system had already removed some of the old entries on its own. \
                                            Nothing extra was removed."
                    .to_string()
            }
            notice => notice.plain_text(),
        });
    }
    card.technical = helper_technical(run);
    card
}

/// A helper job that did not end well. Words follow what really went: the helper's say "nothing" only when nothing
/// had been unlinked, so what it did remove is said first.
fn helper_failed(run: &Run, end: &JobEnd, lock: LockAge) -> CardView {
    let mut card = result("Tidewise couldn't clean up".to_string());
    let again = |card: &mut CardView, words: &str| {
        card.primary = Some((Press::ReviewAgain, words.to_string()));
        card.secondary = Some((Press::BackToCleanUp, "Back to Clean up".to_string()));
    };
    let (removed, _) = removed_total(run);
    let lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    let body = match end {
        JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)) => {
            if run.kind == Kind::Logs {
                card.title = "The journal changed since you reviewed it".to_string();
                again(&mut card, "Review again");
                "The files don't match your review any more. Nothing was removed.".to_string()
            } else {
                card.title = "Package files changed since you reviewed them".to_string();
                again(&mut card, "Review again");
                "Something installed or updated packages in the meantime. Nothing was changed."
                    .to_string()
            }
        }
        JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)) => {
            card.title = "Another program is changing packages".to_string();
            again(&mut card, "Try again");
            let words = locked_words(lock);
            card.commands = words.commands.iter().map(|line| line.to_string()).collect();
            words.body.to_string()
        }
        JobEnd::Finished(Outcome::Error(kind)) => kind.plain_text().to_string(),
        JobEnd::NotAuthorised { stderr } => {
            card.technical = lines(stderr);
            // Opens the review again; the password is only asked for after its red button (decision 0016).
            again(&mut card, "Review again");
            NOT_AUTHORISED.to_string()
        }
        JobEnd::NoPolkitAgent { stderr } => {
            card.technical = lines(stderr);
            NO_POLKIT_AGENT.to_string()
        }
        JobEnd::HelperMissing => {
            "Tidewise's helper is not installed, so Tidewise can't remove these. Reinstall \
                                  Tidewise. Nothing was changed."
                .to_string()
        }
        JobEnd::HelperRefusedToStart { stderr } => {
            card.technical = lines(stderr);
            "Tidewise's helper refused to start. Nothing was changed.".to_string()
        }
        JobEnd::CouldNotProtectJob { stderr } => {
            card.technical = lines(stderr);
            CANNOT_PROTECT_JOB.to_string()
        }
        JobEnd::CouldNotStart { reason } => {
            card.technical = lines(reason);
            "Tidewise could not start the password window. Nothing was changed.".to_string()
        }
        JobEnd::NoResult { stderr, .. } => return unknown_result(run, stderr),
        // The model handles both before here.
        JobEnd::Finished(Outcome::Ok) | JobEnd::PromptClosed => return unknown_result(run, ""),
    };
    card.body = vec![body];
    if removed > 0 {
        card.body.insert(
            0,
            format!(
                "{} had already been removed.",
                counted(removed, "file", "files")
            ),
        );
    }
    // "Nothing was changed" covers the caches; after a partial removal it has to be said.
    if removed > 0 && !run.folders.is_empty() {
        card.body.push("App caches were not touched.".to_string());
    }
    card.technical.extend(helper_technical(run));
    card
}

/// The helper gave no result, so how it ended is not known. It removes these files itself, so the card does not speak
/// of pacman. It names files only as "at least": the helper sends the names after its last removal.
fn unknown_result(run: &Run, stderr: &str) -> CardView {
    let mut card = result("The result of the clean-up is unknown".to_string());
    let unknown = if run.kind == Kind::Logs {
        trim_words::UNKNOWN_TRIM_END
    } else {
        clean_words::UNKNOWN_CLEAN_END
    };
    card.body = vec![unknown.to_string()];
    let (removed, _) = removed_total(run);
    if removed > 0 {
        card.body.push(format!(
            "At least {} removed.",
            counted(removed, "file was", "files were")
        ));
    }
    // The app caches go only after a helper that finished well (`run_clean`).
    if !run.folders.is_empty() {
        card.body.push("App caches were not touched.".to_string());
    }
    card.body
        .push("Go back to Clean up to look again and see what is left.".to_string());
    card.technical = stderr.lines().map(str::to_string).collect();
    card.technical.extend(helper_technical(run));
    card
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use tidewise_core::app_caches::CacheDeleted;
    use tidewise_core::cache_tiers::tier_of;
    use tidewise_core::delete::{Deleted, Left};
    use tidewise_core::trash::{Emptied, ItemDeleted, ItemInfo, ItemKind, TrashItem};
    use tidewise_core::trashinfo;
    use tidewise_core::walk::Measured;
    use tidewise_helper_protocol::{ErrorKind, Event, Freed, Outcome, RemovedFiles, parse_request};
    use tidewise_journal::{Content, JournalFile};

    use super::*;
    use crate::testing::TempDir;

    const MB: u64 = 1_000_000;
    /// 15 Dec 2026, noon UTC.
    const NOW: u64 = 1_797_336_000_000_000;
    const DAY: u64 = 86_400_000_000;

    fn file(name: &str, version: &str) -> String {
        format!("{name}-{version}-1-any.pkg.tar.zst")
    }

    /// A package cache of `a` (installed at 3.0) and `b` (not installed), each file 1 block.
    fn packages(temp: &Path) -> PackageScan {
        let folder = temp.join("pkg");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        for name in [
            file("a", "1.0"),
            file("a", "2.0"),
            file("a", "3.0"),
            file("b", "1.0"),
        ] {
            fs::write(folder.join(name), "data").unwrap();
        }
        let owner = fs::metadata("/proc/self").unwrap().uid();
        let installed = vec![("a".to_string(), "3.0-1".to_string())];
        PackageScan::read(&[folder], owner, installed, Vec::new(), None)
    }

    fn cache(name: &str, megabytes: u64, in_use: &[&str]) -> AppCache {
        let (tier, why) = tier_of(name);
        AppCache {
            name: name.into(),
            identity: (1, 1),
            tier,
            why,
            measured: Measured {
                disk_bytes: megabytes * MB,
                files: 10,
                ..Measured::default()
            },
            others_can_write: false,
            in_use: in_use.iter().map(|name| name.to_string()).collect(),
        }
    }

    fn caches() -> AppCaches {
        AppCaches {
            folder: "/home/u/.cache".into(),
            rows: vec![
                cache("Proton", 1, &[]),
                cache("mozilla", 1_100, &["firefox"]),
                cache("thumbnails", 20, &[]),
                cache("yay", 505, &[]),
                cache("google-chrome", 858, &[]),
                cache("mpv", 13, &[]),
            ],
            loose_files: 5,
            loose_bytes: 20_000,
            ..AppCaches::default()
        }
    }

    fn item(name: &str, megabytes: u64, files: u64) -> TrashItem {
        TrashItem {
            trash: "/home/u/.local/share/Trash".into(),
            file_name: name.into(),
            stamp: None,
            original: Some(Path::new("/home/u/Videos").join(name)),
            deleted: Some(trashinfo::Deleted {
                year: 2026,
                month: 12,
                day: 2,
                hour: 1,
                minute: 0,
                second: 0,
            }),
            info: ItemInfo::Read,
            kind: ItemKind::Folder,
            measured: Measured {
                disk_bytes: megabytes * MB,
                files,
                ..Measured::default()
            },
            others_can_write: false,
        }
    }

    fn journal_name(number: u64) -> String {
        format!("system@0123456789abcdef0123456789abcdef-{number:016x}-0000000000000007.journal")
    }

    /// One archived file 40 to 20 days old, one 20 to 10, and the one being written.
    fn journal() -> Journal {
        let archived = |number, from: u64, to: u64| JournalFile {
            path: Path::new("/var/log/journal/m").join(journal_name(number)),
            disk_bytes: 100 * MB,
            content: Content::Archived {
                head_us: NOW - from * DAY,
                tail_us: NOW - to * DAY,
            },
        };
        Journal {
            files: vec![
                archived(1, 40, 20),
                archived(2, 20, 10),
                JournalFile {
                    path: "/var/log/journal/m/system.journal".into(),
                    disk_bytes: 50 * MB,
                    content: Content::Active {
                        head_us: NOW - 10 * DAY,
                        tail_us: NOW,
                    },
                },
            ],
            ..Journal::default()
        }
    }

    fn findings(temp: &Path) -> Findings {
        Findings {
            packages: Ok(packages(temp)),
            caches: Ok(caches()),
            trash: Trash {
                items: vec![item("clip.mp4", 48, 1), item("node_modules", 620, 14_460)],
                ..Trash::default()
            },
            journal: Ok(journal()),
            now_us: NOW,
            home: "/home/u".into(),
        }
    }

    /// A model that has scanned.
    fn scanned(temp: &TempDir) -> CleanModel {
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        model.scanned(number, findings(temp.path()));
        model
    }

    fn overview(model: &CleanModel) -> Overview {
        match model.view() {
            View::Overview(overview) => overview,
            other => panic!("not the overview: {other:?}"),
        }
    }

    fn card(model: &CleanModel) -> CardView {
        match model.view() {
            View::Card(card) => card,
            other => panic!("not a card: {other:?}"),
        }
    }

    fn running(model: &CleanModel) -> Running {
        match model.view() {
            View::Running(running) => running,
            other => panic!("not running: {other:?}"),
        }
    }

    fn planned(work: Option<Work>) -> (u64, CleanPlanned) {
        match work {
            Some(Work::Run(number, planned)) => (number, *planned),
            other => panic!("no run: {other:?}"),
        }
    }

    fn primary(card: &CardView) -> &str {
        card.primary.as_ref().map_or("", |(_, words)| words)
    }

    fn headings(card: &CardView) -> Vec<&str> {
        card.sections.iter().map(|s| s.heading.as_str()).collect()
    }

    fn done(model: &mut CleanModel, number: u64, end: CleanEnd) {
        model.run_news(number, CleanNews::Done(Box::new(end)));
    }

    fn helper_ok() -> Option<(JobEnd, LockAge)> {
        Some((JobEnd::Finished(Outcome::Ok), LockAge::Absent))
    }

    fn helper_ended(end: JobEnd) -> CleanEnd {
        CleanEnd {
            helper: Some((end, LockAge::Absent)),
            ..CleanEnd::default()
        }
    }

    fn removed_folder(name: &str, files: u64, left: &[(&str, Why_)]) -> CacheDeleted {
        CacheDeleted {
            name: name.into(),
            in_use: Vec::new(),
            deleted: Deleted {
                files,
                bytes: files * MB,
                left: left
                    .iter()
                    .map(|(path, why)| Left {
                        path: path.into(),
                        why: *why,
                    })
                    .collect(),
                left_total: left.len() as u64,
                ..Deleted::default()
            },
        }
    }

    #[test]
    fn a_first_open_scans_once() {
        let mut model = CleanModel::default();
        assert_eq!(model.view(), View::Scanning);
        assert!(matches!(model.opened(), Some(Work::Scan(_))));
        assert!(model.opened().is_none());
    }

    #[test]
    fn the_screen_after_a_scan_ticks_what_rebuilds_itself() {
        let temp = TempDir::new("model-overview");
        let shown = overview(&scanned(&temp));
        let titles: Vec<_> = shown
            .groups
            .iter()
            .map(|g| (g.title.as_str(), g.checked))
            .collect();
        assert_eq!(
            titles,
            [
                ("Old package versions", true),
                ("Installers of apps you uninstalled", true),
                ("App caches", true),
            ]
        );
        let caches = &shown.groups[2];
        // google-chrome and thumbnails: mozilla is in use, yay costs a download, mpv is unknown.
        assert_eq!(caches.size, "878.0 MB");
        assert_eq!(
            caches.detail,
            "Thumbnails, shader and web caches. Apps make them again as you use them. 2 of 5 folders are ticked."
        );
        assert_eq!(caches.link, "Show 5 folders");
        assert!(shown.groups[0].password && shown.groups[1].password && !caches.password);
        assert_eq!(
            shown.groups[1].detail,
            "1 app. To install one of them again, it is downloaded again."
        );
        let keeps: Vec<_> = shown.groups[0]
            .picker
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(keeps, ["3", "2", "1"]);
        assert!(
            shown.review.starts_with("Review ") && shown.review.ends_with('…'),
            "{}",
            shown.review
        );

        let look: Vec<_> = shown
            .look
            .iter()
            .map(|l| (l.title.as_str(), l.button.as_str()))
            .collect();
        assert_eq!(
            look,
            [
                ("Trash", "Review…"),
                ("Old system logs", "Review…"),
                ("Apps you don't need", "Open in Apps"),
            ]
        );
        assert_eq!(
            shown.look[0].detail,
            "2 items you deleted, the oldest from 2 Dec. Emptying it deletes your own files for good."
        );
        assert_eq!(shown.look[0].size, "668.0 MB");
        assert!(
            shown.look[1]
                .detail
                .starts_with("The system's record of what happened, from ")
        );
        assert_eq!(shown.look[2].size, "—");
        assert_eq!(shown.empty, None);
    }

    #[test]
    fn what_is_ticked_is_what_the_big_number_counts() {
        let temp = TempDir::new("model-ticks");
        let mut model = scanned(&temp);
        let all = overview(&model).selected;
        model.toggle_group(Group::AppCaches);
        let without_caches = overview(&model).selected;
        assert_ne!(all, without_caches);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        let none = overview(&model);
        assert_eq!((none.selected.as_str(), none.review.as_str()), ("0 B", ""));
        // Keeping one version frees more than keeping three.
        model.toggle_group(Group::OldVersions);
        let three = overview(&model).selected;
        model.choose_keep(2);
        assert_ne!(overview(&model).selected, three);
    }

    #[test]
    fn a_review_lists_exactly_what_goes() {
        let temp = TempDir::new("model-review");
        let mut model = scanned(&temp);
        model.choose_keep(2);
        assert!(model.press(Press::Review).is_none());
        let shown = card(&model);
        assert!(shown.title.starts_with("Remove ") && shown.title.ends_with(" for good?"));
        assert_eq!(
            shown.body,
            [
                "These are deleted, not moved to Trash. Caches come back as apps need them; your own files are not \
              touched."
            ]
        );
        assert_eq!(
            headings(&shown),
            [
                "Old package versions · keep 1 · 1 app, 2 files",
                "Installers of apps you uninstalled · 1 file",
                "App caches · 2 folders, about 20 files",
            ]
        );
        assert_eq!(shown.sections[0].rows[0].title, "a");
        assert_eq!(shown.sections[0].rows[0].detail, "1.0-1 · 2.0-1");
        assert_eq!(
            shown.after,
            ["You'll be asked for your password once, for the package files."]
        );
        assert!(
            shown
                .technical
                .iter()
                .any(|line| line.contains(&file("b", "1.0")))
        );
        assert!(shown.danger && primary(&shown).starts_with("Remove "));

        let (_, planned) = planned(model.press(Press::Confirm));
        let request = parse_request(&planned.helper.unwrap().json).unwrap();
        let tidewise_helper_protocol::Action::CleanPackageCache(clean) = request.action else {
            panic!("not a clean");
        };
        assert_eq!(clean.old_versions, [file("a", "1.0"), file("a", "2.0")]);
        assert_eq!(clean.removed_apps, [file("b", "1.0")]);
        let (_, names) = planned.caches.unwrap();
        let names: BTreeSet<OsString> = names.into_iter().collect();
        assert_eq!(
            names,
            ["google-chrome", "thumbnails"].map(OsString::from).into()
        );
        assert!(planned.measured.contains(&PathBuf::from("/home/u/.cache")));
        assert!(model.running());
    }

    #[test]
    fn caches_alone_ask_for_no_password_and_back_keeps_the_ticks() {
        let temp = TempDir::new("model-caches-only");
        let mut model = scanned(&temp);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        model.press(Press::Review);
        assert!(card(&model).after.is_empty());
        model.press(Press::Back);
        assert!(!overview(&model).groups[0].checked);
        model.press(Press::Review);
        let (_, planned) = planned(model.press(Press::Confirm));
        assert!(planned.helper.is_none() && planned.caches.is_some());
    }

    #[test]
    fn a_closed_password_window_goes_back_to_the_review() {
        let temp = TempDir::new("model-closed");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = CleanEnd {
            helper: Some((JobEnd::PromptClosed, LockAge::Absent)),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        assert!(!model.running());
        let shown = card(&model);
        assert!(shown.danger);
        assert_eq!(
            shown.note,
            "The password prompt was closed. Nothing was changed."
        );
    }

    #[test]
    fn no_polkit_agent_has_one_button() {
        let temp = TempDir::new("model-no-agent");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = JobEnd::NoPolkitAgent {
            stderr: "no agent".to_string(),
        };
        done(&mut model, number, helper_ended(end));
        let shown = card(&model);
        assert_eq!(shown.body, [NO_POLKIT_AGENT]);
        assert_eq!(primary(&shown), "Back to Clean up");
        assert_eq!(shown.secondary, None);
    }

    fn refused_password() -> CleanEnd {
        helper_ended(JobEnd::NotAuthorised {
            stderr: "Not authorized".to_string(),
        })
    }

    #[test]
    fn a_refused_password_offers_to_review_again() {
        let temp = TempDir::new("model-refused");
        for review in [Press::Review, Press::LogsReview] {
            let mut model = scanned(&temp);
            model.press(review);
            let (number, _) = planned(model.press(Press::Confirm));
            done(&mut model, number, refused_password());
            let shown = card(&model);
            assert_eq!(shown.title, "Tidewise couldn't clean up", "{review:?}");
            assert_eq!(shown.body, [NOT_AUTHORISED], "{review:?}");
            assert_eq!(
                shown.primary,
                Some((Press::ReviewAgain, "Review again".to_string())),
                "{review:?}"
            );
            assert_eq!(
                shown.secondary,
                Some((Press::BackToCleanUp, "Back to Clean up".to_string())),
                "{review:?}"
            );
            assert!(!shown.danger, "{review:?}");
        }
    }

    /// Confirms the review on screen, is refused, and presses the card's "Review again".
    fn review_again_after_a_refusal(model: &mut CleanModel, temp: &TempDir) {
        let (number, _) = planned(model.press(Press::Confirm));
        done(model, number, refused_password());
        assert_eq!(primary(&card(model)), "Review again");
        let Some(Work::Scan(number)) = model.press(Press::ReviewAgain) else {
            panic!("no scan");
        };
        model.scanned(number, findings(temp.path()));
    }

    #[test]
    fn review_again_after_a_refused_password_keeps_the_choices() {
        let temp = TempDir::new("model-refused-choices");
        let mut model = scanned(&temp);
        model.choose_keep(1);
        model.toggle_group(Group::AppCaches);
        model.press(Press::Review);
        let review = card(&model);
        review_again_after_a_refusal(&mut model, &temp);
        assert_eq!(card(&model), review);
        model.press(Press::Back);
        let shown = overview(&model);
        assert_eq!(shown.groups[0].picker_current, 1, "keep 2");
        assert!(!shown.groups[2].checked, "app caches");

        let mut model = scanned(&temp);
        model.press(Press::LogsReview);
        model.choose_age(0);
        let review = card(&model);
        review_again_after_a_refusal(&mut model, &temp);
        assert_eq!(card(&model), review);
        assert_eq!(card(&model).picker_current, 0, "1 week");
    }

    /// The card after the review on screen is confirmed, the helper names `removed` and then ends with no result.
    fn unknown_result_card(model: &mut CleanModel, removed: &[&str]) -> CardView {
        let (number, _) = planned(model.press(Press::Confirm));
        if !removed.is_empty() {
            let names = RemovedFiles {
                names: removed.iter().map(|name| name.to_string()).collect(),
            };
            model.run_news(number, CleanNews::Helper(Event::RemovedFiles(names)));
        }
        let end = JobEnd::NoResult {
            exit: Some(1),
            unreadable: 0,
            stderr: "the helper stopped".to_string(),
        };
        done(model, number, helper_ended(end));
        card(model)
    }

    fn assert_unknown_result(shown: &CardView, body: &[&str], removed: &[&str]) {
        assert_eq!(shown.title, "The result of the clean-up is unknown");
        assert_eq!(shown.body, body);
        assert_eq!(primary(shown), "Back to Clean up");
        assert_eq!(shown.secondary, None);
        assert!(shown.commands.is_empty() && shown.after.is_empty());
        for line in &shown.body {
            assert!(
                !line.contains("pacman") && !line.contains("fuser"),
                "{line}"
            );
        }
        let technical: Vec<&str> = ["the helper stopped"]
            .into_iter()
            .chain(removed.iter().copied())
            .collect();
        assert_eq!(shown.technical, technical);
    }

    const PACKAGES_UNKNOWN: &str =
        "How it ended is not known. Some old package files may have been removed.";
    const LOGS_UNKNOWN: &str =
        "How it ended is not known. Some old journal entries may have been removed.";
    const LOOK_AGAIN: &str = "Go back to Clean up to look again and see what is left.";
    const CACHES_LEFT: &str = "App caches were not touched.";

    #[test]
    fn an_unknown_result_of_a_package_clean_claims_only_what_is_known() {
        let temp = TempDir::new("model-unknown");
        let one = [file("a", "1.0"), format!("{}.sig", file("a", "1.0"))];
        let one: Vec<&str> = one.iter().map(String::as_str).collect();
        let two = [file("a", "1.0"), file("a", "2.0")];
        let two: Vec<&str> = two.iter().map(String::as_str).collect();
        let none: [&str; 0] = [];
        let cases: [(bool, &[&str], Option<&str>); 6] = [
            (true, &none, None),
            (true, &one, Some("At least 1 file was removed.")),
            (true, &two, Some("At least 2 files were removed.")),
            (false, &none, None),
            (false, &one, Some("At least 1 file was removed.")),
            (false, &two, Some("At least 2 files were removed.")),
        ];
        for (caches, removed, at_least) in cases {
            let mut model = scanned(&temp);
            if !caches {
                model.toggle_group(Group::AppCaches);
            }
            model.press(Press::Review);
            let shown = unknown_result_card(&mut model, removed);
            let body: Vec<&str> = [
                Some(PACKAGES_UNKNOWN),
                at_least,
                caches.then_some(CACHES_LEFT),
                Some(LOOK_AGAIN),
            ]
            .into_iter()
            .flatten()
            .collect();
            assert_unknown_result(&shown, &body, removed);
        }
    }

    #[test]
    fn an_unknown_result_of_a_logs_trim_claims_only_what_is_known() {
        let temp = TempDir::new("model-unknown-logs");
        let name = journal_name(1);
        let cases: [(&[&str], Option<&str>); 2] = [
            (&[], None),
            (&[&name], Some("At least 1 file was removed.")),
        ];
        for (removed, at_least) in cases {
            let mut model = scanned(&temp);
            model.press(Press::LogsReview);
            let shown = unknown_result_card(&mut model, removed);
            let body: Vec<&str> = [Some(LOGS_UNKNOWN), at_least, Some(LOOK_AGAIN)]
                .into_iter()
                .flatten()
                .collect();
            assert_unknown_result(&shown, &body, removed);
        }
    }

    #[test]
    fn a_changed_package_list_offers_to_review_again() {
        let temp = TempDir::new("model-changed");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = CleanEnd {
            helper: Some((
                JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
                LockAge::Absent,
            )),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Package files changed since you reviewed them");
        assert_eq!(
            shown.body,
            ["Something installed or updated packages in the meantime. Nothing was changed."]
        );
        assert_eq!(primary(&shown), "Review again");
        assert!(!shown.danger);
        let Some(Work::Scan(number)) = model.press(Press::ReviewAgain) else {
            panic!("no scan");
        };
        model.scanned(number, findings(temp.path()));
        assert!(card(&model).danger, "the review, with what is there now");
    }

    #[test]
    fn a_busy_pacman_uses_the_lock_words() {
        let temp = TempDir::new("model-lock");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let end = CleanEnd {
            helper: Some((
                JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)),
                LockAge::MaybeInUse,
            )),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Another program is changing packages");
        assert_eq!(shown.commands.len(), 2);
        assert_eq!(primary(&shown), "Try again");
    }

    #[test]
    fn the_progress_counts_files_and_never_goes_back() {
        let temp = TempDir::new("model-progress");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        assert_eq!(running(&model).title, "Cleaning…");
        let names = RemovedFiles {
            names: vec![file("a", "1.0")],
        };
        model.run_news(number, CleanNews::Helper(Event::RemovedFiles(names)));
        let first = running(&model);
        assert_eq!(first.summary, "1 of 21 removed");
        assert_eq!(first.stages[0].label, "Package files");
        assert_eq!(first.stages[1].label, "App caches");
        model.run_news(
            number,
            CleanNews::Cache(tidewise_core::app_caches::CacheProgress {
                folder: 0,
                files: 10,
            }),
        );
        let second = running(&model);
        assert!(second.percent >= first.percent);
        assert_eq!(second.stages[0].state, crate::clean_view::StageState::Done);
        assert_eq!(second.summary, "11 of 21 removed");
    }

    #[test]
    fn a_clean_that_finished_says_what_was_measured_and_what_went() {
        let temp = TempDir::new("model-done");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let names = RemovedFiles {
            names: vec![file("a", "1.0"), file("b", "1.0")],
        };
        model.run_news(number, CleanNews::Helper(Event::RemovedFiles(names)));
        let freed = Freed {
            files: 2,
            bytes: 8_192,
            linked_files: 0,
        };
        model.run_news(number, CleanNews::Helper(Event::Freed(freed)));
        let end = CleanEnd {
            helper: helper_ok(),
            caches: Some(Ok(vec![
                removed_folder("google-chrome", 10, &[]),
                removed_folder("thumbnails", 10, &[]),
            ])),
            freed: 1_600 * MB,
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "1.60 GB freed");
        assert_eq!(shown.body, ["Clean-up finished"]);
        assert_eq!(shown.after, ["Measured again after cleaning."]);
        assert_eq!(primary(&shown), "Back to Clean up");
        let rows: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [("Package files", "2 removed"), ("App caches", "2 folders")]
        );
        assert!(shown.technical.iter().any(|line| line == &file("a", "1.0")));
        assert!(matches!(
            model.press(Press::BackToCleanUp),
            Some(Work::Scan(_))
        ));
    }

    #[test]
    fn things_left_are_named_with_their_reason() {
        let temp = TempDir::new("model-left");
        let mut model = scanned(&temp);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let mut chrome = removed_folder("google-chrome", 0, &[]);
        chrome.in_use = vec!["chrome".to_string()];
        let end = CleanEnd {
            caches: Some(Ok(vec![
                chrome,
                removed_folder(
                    "thumbnails",
                    9,
                    &[("thumbnails/large/x.png", Why_::OtherOwner)],
                ),
            ])),
            freed: 770 * MB,
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Clean-up finished, with 2 things left");
        let rows: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "google-chrome",
                    "chrome opened it before cleaning started. Left as it was."
                ),
                (
                    "thumbnails/large/x.png",
                    "Owned by someone else, not you. Tidewise only removes what you own."
                ),
            ]
        );
        assert_eq!(
            shown.after,
            ["Everything else on the list was removed: 770.0 MB freed."]
        );
    }

    #[test]
    fn nothing_removed_is_said_only_when_nothing_went() {
        let temp = TempDir::new("model-nothing");
        let mut model = scanned(&temp);
        model.toggle_group(Group::OldVersions);
        model.toggle_group(Group::RemovedApps);
        model.press(Press::Review);
        let (number, _) = planned(model.press(Press::Confirm));
        let mut chrome = removed_folder("google-chrome", 0, &[]);
        chrome.in_use = vec!["chrome".to_string()];
        let end = CleanEnd {
            caches: Some(Ok(vec![chrome])),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        assert_eq!(card(&model).after, ["Nothing was removed."]);
    }

    #[test]
    fn the_app_caches_card_lists_every_folder() {
        let temp = TempDir::new("model-folders");
        let mut model = scanned(&temp);
        model.press(Press::ShowCaches);
        let shown = card(&model);
        assert_eq!(shown.title, "App caches");
        let rows: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.check, row.chip.as_str()))
            .collect();
        // Ticked first, then by size; in use has no checkbox; Proton is not a row.
        assert_eq!(
            rows,
            [
                ("google-chrome", Some(true), ""),
                ("thumbnails", Some(true), ""),
                ("mozilla", None, "In use"),
                ("yay", Some(false), ""),
                ("mpv", Some(false), ""),
            ]
        );
        let details: Vec<_> = shown.sections[0]
            .rows
            .iter()
            .map(|r| r.detail.as_str())
            .collect();
        assert_eq!(
            details[2],
            "In use by firefox. Close it, then press Scan again."
        );
        assert_eq!(
            details[3],
            "Needs a download to rebuild: built packages and their sources."
        );
        assert_eq!(details[4], "Tidewise doesn't know this folder.");
        assert_eq!(
            shown.inset,
            ["Kept, not offered: Proton holds sign-ins or keys."]
        );
        assert_eq!(
            shown.after,
            ["Not looked at: 5 loose files in ~/.cache (20 kB)."]
        );
        model.toggle_row(3);
        assert_eq!(
            card(&model).sections[0]
                .rows
                .iter()
                .filter(|r| r.check == Some(true))
                .count(),
            3
        );
        model.press(Press::Back);
        assert!(
            overview(&model).groups[2]
                .detail
                .ends_with("3 of 5 folders are ticked.")
        );
    }

    #[test]
    fn the_trash_review_names_every_item() {
        let temp = TempDir::new("model-trash");
        let mut model = scanned(&temp);
        model.press(Press::TrashReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Empty the Trash?");
        assert_eq!(
            shown.body,
            [
                "These are files you deleted. Emptying the Trash deletes them for good; they can't be brought back."
            ]
        );
        assert_eq!(
            headings(&shown),
            ["2 items · 14,461 files and folders inside · 668.0 MB"]
        );
        let first = &shown.sections[0].rows[0];
        assert_eq!(first.title, "clip.mp4");
        assert_eq!(first.detail, "from ~/Videos · deleted 2 Dec");
        assert_eq!(primary(&shown), "Delete 2 items for good");
        assert!(shown.danger);
        let (_, planned) = planned(model.press(Press::Confirm));
        assert!(planned.helper.is_none() && planned.trash.is_some());
    }

    #[test]
    fn a_partly_emptied_trash_says_what_stayed() {
        let temp = TempDir::new("model-trash-part");
        let mut model = scanned(&temp);
        model.press(Press::TrashReview);
        let (number, _) = planned(model.press(Press::Confirm));
        let went = |name: &str, gone: bool, not_yours: u64| ItemDeleted {
            trash: "/home/u/.local/share/Trash".into(),
            file_name: name.into(),
            gone,
            deleted: Deleted {
                files: 1,
                left_total: not_yours,
                not_yours,
                left: (0..not_yours)
                    .map(|n| Left {
                        path: format!("{name}/{n}").into(),
                        why: Why_::OtherOwner,
                    })
                    .collect(),
                ..Deleted::default()
            },
        };
        let end = CleanEnd {
            trash: Some(Emptied {
                items: vec![went("clip.mp4", true, 0), went("node_modules", false, 2)],
                info_removed: Vec::new(),
            }),
            freed: 48 * MB,
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "1 of 2 items deleted");
        assert_eq!(
            shown.body,
            [
                "node_modules couldn't be deleted completely: 2 files inside aren't yours. It stays in the Trash.",
                "48.0 MB freed."
            ]
        );
    }

    #[test]
    fn a_trash_that_changed_since_the_review_says_so() {
        let temp = TempDir::new("model-trash-changed");
        let mut model = scanned(&temp);
        model.press(Press::TrashReview);
        let (number, _) = planned(model.press(Press::Confirm));
        let changed = |name: &str| ItemDeleted {
            trash: "/home/u/.local/share/Trash".into(),
            file_name: name.into(),
            gone: false,
            deleted: Deleted {
                left: vec![Left {
                    path: name.into(),
                    why: Why_::Changed,
                }],
                left_total: 1,
                ..Deleted::default()
            },
        };
        let end = CleanEnd {
            trash: Some(Emptied {
                items: vec![changed("clip.mp4"), changed("node_modules")],
                info_removed: Vec::new(),
            }),
            ..CleanEnd::default()
        };
        done(&mut model, number, end);
        let shown = card(&model);
        assert_eq!(shown.title, "Your Trash changed since you reviewed it");
        assert_eq!(shown.body, ["Nothing was deleted."]);
        assert_eq!(primary(&shown), "Review again");
    }

    #[test]
    fn the_old_logs_review_shows_what_each_age_frees() {
        let temp = TempDir::new("model-logs");
        let mut model = scanned(&temp);
        model.press(Press::LogsReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Remove old system logs?");
        assert_eq!(shown.picker_label, "Remove entries older than");
        let choices: Vec<_> = shown
            .picker
            .iter()
            .map(|c| (c.label.as_str(), c.size.as_str()))
            .collect();
        assert_eq!(
            choices,
            [
                ("1 week", "200.0 MB"),
                ("2 weeks", "100.0 MB"),
                ("1 month", "none")
            ]
        );
        assert_eq!(shown.picker_current, 1, "two weeks, as on the board");
        assert_eq!(primary(&shown), "Remove 100.0 MB of logs");
        assert_eq!(shown.sections[0].rows[0].title, "Removed");
        assert_eq!(shown.sections[0].rows[0].detail, "1 file");
        model.choose_age(2);
        assert_eq!(card(&model).primary, None);
        model.choose_age(0);
        let (_, planned) = planned(model.press(Press::Confirm));
        let request = parse_request(&planned.helper.unwrap().json).unwrap();
        let tidewise_helper_protocol::Action::TrimJournal(trim) = request.action else {
            panic!("not a trim");
        };
        assert_eq!(trim.files, [journal_name(1), journal_name(2)]);
    }

    #[test]
    fn damaged_log_files_are_left_alone_and_the_rest_can_still_go() {
        let temp = TempDir::new("model-logs-damaged");
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        let damaged = |name: &str| JournalFile {
            path: format!("/var/log/journal/m/{name}").into(),
            disk_bytes: 1,
            content: Content::Damaged { name_us: 1 },
        };
        let mut found = findings(temp.path());
        let mut journal = journal();
        journal.files.push(damaged("a.journal~"));
        found.journal = Ok(journal.clone());
        model.scanned(number, found);
        model.press(Press::LogsReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Remove old system logs?");
        assert!(shown.danger, "the trim is still possible");
        let line = |card: &CardView, words: &str| card.after.iter().any(|line| line == words);
        assert!(
            line(&shown, "1 damaged log file is left alone."),
            "{:?}",
            shown.after
        );
        // Said also when nothing is old enough.
        model.choose_age(2);
        assert!(line(&card(&model), "1 damaged log file is left alone."));

        journal.files.push(damaged("b.journal"));
        model.findings.as_mut().unwrap().journal = Ok(journal);
        assert!(line(&card(&model), "2 damaged log files are left alone."));
    }

    #[test]
    fn a_journalctl_that_gives_no_answer_blocks_the_logs() {
        for why in [CantRead::TimedOut, CantRead::Killed] {
            let temp = TempDir::new("model-logs-stuck");
            let mut model = CleanModel::default();
            let Some(Work::Scan(number)) = model.opened() else {
                panic!("no scan");
            };
            let mut found = findings(temp.path());
            found.journal = Err(why);
            model.scanned(number, found);
            model.press(Press::LogsReview);
            let shown = card(&model);
            assert_eq!(shown.title, "One old log file can't be read", "{why:?}");
            assert_eq!(
                shown.body,
                [
                    "Tidewise can't tell what it holds, so nothing can be removed until it's gone or readable."
                ]
            );
            assert!(!shown.danger && shown.primary.is_none());
        }
    }

    #[test]
    fn logs_that_cannot_be_read_offer_the_command_and_nothing_else() {
        let temp = TempDir::new("model-logs-closed");
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        let mut found = findings(temp.path());
        found.journal = Err(CantRead::Permission);
        model.scanned(number, found);
        model.press(Press::LogsReview);
        let shown = card(&model);
        assert_eq!(shown.title, "Can't read the journal's dates");
        assert_eq!(shown.commands, ["sudo usermod -aG systemd-journal $USER"]);
        assert!(!shown.danger);
    }

    /// The card of a trim found on disk: running if it has no outcome yet.
    fn found(outcome: Option<Outcome>) -> Reattached {
        let status = tidewise_helper_protocol::JobStatus {
            format: tidewise_helper_protocol::STATUS_FORMAT,
            helper_pid: 7,
            caller_uid: Some(1000),
            started_at: 1_796_046_180,
            finished_at: outcome.is_some().then_some(1_796_046_240),
            action: tidewise_helper_protocol::Action::TrimJournal(TrimJournal {
                age: JournalAge::OneWeek,
                files: vec![journal_name(1)],
            }),
            progress: None,
            step: None,
            activity: None,
            notices: Vec::new(),
            lines: Vec::new(),
            outcome,
            freed: None,
            removed_files: Vec::new(),
            skipped_folders: Vec::new(),
        };
        let answer = if status.outcome.is_some() {
            crate::reattach::Answer::Ended(Box::new(status))
        } else {
            crate::reattach::Answer::Watch(Box::new(status))
        };
        crate::reattach::next(None, answer, "0").now.unwrap()
    }

    #[test]
    fn a_job_found_running_or_over_is_shown_here() {
        let temp = TempDir::new("model-reattach");
        let mut model = CleanModel::default();
        assert!(model.show_reattached(found(None)));
        assert_eq!(running(&model).title, "Removing old journal entries");
        assert!(model.press(Press::ScanAgain).is_none());
        model.clear_reattached();
        assert!(model.reattached().is_none());
        assert!(matches!(model.opened(), Some(Work::Scan(_))));

        let mut model = scanned(&temp);
        assert!(model.show_reattached(found(Some(Outcome::Ok))));
        let shown = card(&model);
        assert_eq!(primary(&shown), "Back to Clean up");
        assert!(matches!(
            model.press(Press::BackToCleanUp),
            Some(Work::Scan(_))
        ));
        assert!(model.reattached().is_none());
    }

    #[test]
    fn a_review_or_a_run_is_not_replaced_by_a_found_job() {
        let temp = TempDir::new("model-reattach-busy");
        let mut model = scanned(&temp);
        model.press(Press::Review);
        assert!(!model.show_reattached(found(None)));
        planned(model.press(Press::Confirm));
        assert!(!model.show_reattached(found(None)));
    }

    #[test]
    fn closing_stops_the_apps_own_deleting_but_not_the_helpers() {
        let temp = TempDir::new("model-closing");
        let mut model = scanned(&temp);
        assert_eq!(model.closing(), None);
        model.press(Press::Review);
        model.press(Press::Confirm);
        assert_eq!(model.closing(), Some(Closing::Own));

        let mut model = scanned(&temp);
        model.press(Press::LogsReview);
        model.press(Press::Confirm);
        assert_eq!(model.closing(), Some(Closing::Helper));
    }

    #[test]
    fn nothing_to_clean_keeps_the_rows_to_look_at() {
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        model.scanned(
            number,
            Findings {
                packages: Ok(PackageScan::default()),
                caches: Ok(AppCaches::default()),
                trash: Trash::default(),
                journal: Ok(Journal::default()),
                now_us: NOW,
                home: "/home/u".into(),
            },
        );
        let shown = overview(&model);
        let (title, body) = shown.empty.unwrap();
        assert_eq!(title, "Nothing to clean right now");
        assert_eq!(
            body,
            "No old package versions to remove with keep 3, no installers of uninstalled apps, and the app caches \
             Tidewise knows are small."
        );
        assert_eq!(shown.look.last().unwrap().title, "Apps you don't need");
    }

    #[test]
    fn the_logs_row_shows_what_two_weeks_frees_and_the_review_the_whole_journal() {
        let temp = TempDir::new("model-logs-row");
        let mut model = scanned(&temp);
        let journal = journal();
        let two_weeks = trim_plan(&journal, Age::TwoWeeks, NOW).unwrap();
        assert!(!two_weeks.files.is_empty());
        let row = overview(&model).look[1].clone();
        assert_eq!(row.size, format_size(two_weeks.total_disk_bytes));
        assert_eq!(row.size_note, "older than 2 weeks");

        let all = format_size(journal.files.iter().map(|file| file.disk_bytes).sum());
        model.press(Press::LogsReview);
        let line = format!("The journal takes {all} on this computer.");
        assert!(card(&model).body.contains(&line), "{:?}", card(&model).body);
        // The row keeps to the default, whatever the picker says.
        model.choose_age(2);
        model.press(Press::Back);
        assert_eq!(overview(&model).look[1], row);
    }

    #[test]
    fn a_logs_row_with_nothing_old_enough_says_none() {
        let temp = TempDir::new("model-logs-row-none");
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        let mut found = findings(temp.path());
        // Before every file in it ended.
        found.now_us = 1;
        model.scanned(number, found);
        let row = overview(&model).look[1].clone();
        assert_eq!(row.size, "none");
        assert_eq!(row.size_note, "older than 2 weeks");
    }

    #[test]
    fn a_finished_job_makes_the_next_visit_scan_again() {
        let temp = TempDir::new("model-stale");
        let mut model = scanned(&temp);
        assert!(model.opened().is_none(), "nothing happened");
        model.job_finished();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no rescan");
        };
        model.scanned(number, findings(temp.path()));
        assert!(model.opened().is_none(), "scanned since");
    }

    #[test]
    fn a_job_that_finishes_during_a_scan_counts_for_the_next_visit() {
        let temp = TempDir::new("model-stale-scanning");
        let mut model = CleanModel::default();
        let Some(Work::Scan(number)) = model.opened() else {
            panic!("no scan");
        };
        model.job_finished();
        assert!(model.opened().is_none(), "one scan at a time");
        model.scanned(number, findings(temp.path()));
        assert!(matches!(model.opened(), Some(Work::Scan(_))));
    }
}
