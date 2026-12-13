//! The running-job card, the same for an install and a system update (WBS 6.17). No Slint types.

use crate::install_view::{StageState, StageView};
use crate::job::Job;
use crate::live::Live;
use crate::size_text::format_size;
use tidewise_helper_protocol::{Activity, Notice, Phase as Stage, Step};
use tidewise_pacman::PlanItem;

/// Which job the card is about: only the words differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Install,
    Update,
}

impl JobKind {
    /// "Installing" or "Updating".
    fn doing(self) -> &'static str {
        match self {
            Self::Install => "Installing",
            Self::Update => "Updating",
        }
    }
}

/// What the running card says. There is no button that stops anything.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JobCard {
    pub title: String,
    pub body: String,
    /// Under the card once the helper speaks (threat model T-17).
    pub hint: String,
    pub stages: Vec<StageView>,
    /// 0 to 100, for the bar.
    pub percent: u8,
    pub percent_text: String,
    /// No real figure is known: the bar moves instead.
    pub indeterminate: bool,
    pub panel: JobPanel,
}

/// What the card says under the bar (WBS 6.17).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JobPanel {
    /// "Now: firefox 68.2 MB", or empty.
    pub now_line: String,
    /// "Last activity 2 s ago · About 420 kB/s", empty before the helper speaks.
    pub status: String,
    /// The slow or no-data note, or empty.
    pub net_note: String,
    /// The amber "keep this computer on" note.
    pub keep_on: bool,
    pub details_open: bool,
    pub details: String,
    /// A card that is not running but has pacman's lines: "Show details" (WBS 6.25b).
    pub offer_details: bool,
}

/// The amber note while the helper runs, and the one on the confirm screen (board cards 2 and 9).
pub const KEEP_ON: &str = "Keep this computer on until this finishes.";
pub const KEEP_ON_DETAIL: &str =
    "Don't restart, shut down or log out; your desktop may not warn you. Leave a laptop lid open.";
pub const CONFIRM_NOTE: &str = "Once it starts, keep this computer on until it finishes. Don't restart, shut down or log out while it runs.";
pub const NO_DATA: &str = "No new data for 30 seconds. pacman may be trying another mirror; if none answers, it stops and Tidewise will tell you.";

/// The title and first line of a done card when the helper could not check the result (`RemovalCheckSkipped`): only
/// what pacman said, the same on install, update and removal.
pub const CHECK_SKIPPED_TITLE: &str = "pacman finished";
pub const CHECK_SKIPPED_LINE: &str = "pacman reported success.";
/// The restart advice on such a card: it names what was on the list, not what was installed.
pub const RESTART_UNCONFIRMED: &str =
    "The list included a new kernel or core system part. Restart when convenient.";

/// The amber note when the helper could not compare the installed lists.
pub const CHECK_SKIPPED: &str = "Tidewise couldn't check afterwards which packages were removed, because it couldn't \
                                 read the installed list. Apps shows what is installed now.";
/// The amber note for a done card, if the helper said it could not check what was removed.
pub fn check_note(notices: &[Notice]) -> String {
    if notices.contains(&Notice::RemovalCheckSkipped) {
        CHECK_SKIPPED.to_string()
    } else {
        String::new()
    }
}

/// `items` and `download_total` are the confirmed list and its download size: the figures the helper's are
/// measured against, and never trusted beyond (review 6.17 R-06). `None`: not known (a reopened job).
pub fn job_card(
    job: &Job,
    kind: JobKind,
    items: &[PlanItem],
    download_total: Option<u64>,
) -> JobCard {
    let live = &job.live;
    if !live.heard() {
        return JobCard {
            title: "Waiting for your password".to_string(),
            body: "Your desktop asks for it. Tidewise never sees your password.".to_string(),
            stages: run_stages(kind, None),
            ..JobCard::default()
        };
    }
    let downloads = Downloads::new(live, items, download_total);
    let mut card = match checking(job) {
        Some(step) => checking_card(job, kind, step),
        None => run_card(job, kind, items, &downloads),
    };
    card.hint = format!("{} can't be stopped halfway.", kind.doing());
    card.panel.keep_on = true;
    card.panel.details_open = live.details_open();
    card.panel.details = live.details_text().to_string();
    card.panel.status = last_activity(live.quiet_for());
    // Speed and notes only while something is being downloaded.
    let lists_coming =
        checking(job) == Some(Step::GettingLists) && live.lists().iter().any(|list| !list.done);
    let packages_coming =
        checking(job).is_none() && run_stage(job) == Some(DOWNLOADING) && downloads.unfinished;
    if lists_coming || packages_coming {
        // The speed needs no total, only that the bytes have not passed one that is known (`speed_ok`).
        let speed_ok = lists_coming || downloads.speed_ok;
        if let Some(speed) = live.speed().filter(|_| speed_ok) {
            card.panel.status = format!("{} · About {}/s", card.panel.status, format_size(speed));
            // The time left needs a total the bytes fit (`bar_ok`); `Live` leaves it out while a note shows.
            if let Some(seconds) = live
                .time_left()
                .filter(|_| packages_coming && downloads.bar_ok)
            {
                card.panel.status = format!("{} · {}", card.panel.status, time_left_text(seconds));
            }
        }
        if live.no_data() {
            card.panel.net_note = NO_DATA.to_string();
        } else if let Some(speed) = live.slow_speed().filter(|_| speed_ok) {
            card.panel.net_note = slow_note(speed, live.since_data());
        }
    }
    card
}

/// The check the helper is on, while nothing shows that the real run has begun.
fn checking(job: &Job) -> Option<Step> {
    let past_checking = job
        .progress
        .is_some_and(|progress| progress.phase != Stage::Checking)
        || job.live.verifying()
        || job.live.packages_seen();
    job.live.step().filter(|step| {
        !past_checking
            && matches!(
                step,
                Step::GettingLists | Step::ReadingDetails | Step::CheckingChoices
            )
    })
}

/// The checks before anything changes: each package list (an update), then the two reads.
fn checking_card(job: &Job, kind: JobKind, step: Step) -> JobCard {
    const READING: &str = "Reading package details";
    const CHOICES: &str = "Checking for choices";
    let at = match step {
        Step::GettingLists => 0,
        Step::ReadingDetails => 1,
        _ => 2,
    };
    let state = |index: usize| match index.cmp(&at) {
        std::cmp::Ordering::Less => StageState::Done,
        std::cmp::Ordering::Equal => StageState::Now,
        std::cmp::Ordering::Greater => StageState::Later,
    };
    let stage = |label: &str, state| StageView {
        label: label.to_string(),
        state,
        detail: String::new(),
    };
    let mut stages = Vec::new();
    if kind == JobKind::Update {
        for list in job.live.lists() {
            let done = list.done || at > 0;
            stages.push(StageView {
                label: list.repo.as_str().to_string(),
                state: if done {
                    StageState::Done
                } else {
                    StageState::Now
                },
                detail: if done {
                    String::new()
                } else {
                    format_size(list.bytes)
                },
            });
        }
        if stages.is_empty() {
            stages.push(stage("Getting package lists", state(0)));
        }
    }
    stages.push(stage(READING, state(1)));
    stages.push(stage(CHOICES, state(2)));
    JobCard {
        title: match at {
            0 => "Getting today's package lists",
            1 => READING,
            _ => CHOICES,
        }
        .to_string(),
        stages,
        indeterminate: true,
        ..JobCard::default()
    }
}

const DOWNLOADING: usize = 1;
const VERIFYING: usize = 2;

/// The five stages of the real run.
fn run_stages(kind: JobKind, now: Option<usize>) -> Vec<StageView> {
    [
        "Checking the list again",
        "Downloading",
        "Checking downloads are genuine",
        kind.doing(),
        "Finishing (pacman hooks)",
    ]
    .iter()
    .enumerate()
    .map(|(index, name)| StageView {
        label: (*name).to_string(),
        detail: String::new(),
        state: match now {
            Some(now) if index < now => StageState::Done,
            Some(now) if index == now => StageState::Now,
            _ => StageState::Later,
        },
    })
    .collect()
}

/// The furthest stage anything has shown. Never backwards.
fn run_stage(job: &Job) -> Option<usize> {
    let from_progress = job.progress.map(|progress| match progress.phase {
        Stage::Checking => 0,
        Stage::Downloading => DOWNLOADING,
        Stage::Installing => 3,
        Stage::Hooks => 4,
    });
    let downloading = job.live.packages_seen().then_some(DOWNLOADING);
    let verifying = job.live.verifying().then_some(VERIFYING);
    from_progress.max(downloading).max(verifying)
}

fn run_card(job: &Job, kind: JobKind, items: &[PlanItem], downloads: &Downloads) -> JobCard {
    let doing = kind.doing();
    let now = run_stage(job);
    let counted = job.progress.filter(|progress| progress.current > 0);
    let mut card = JobCard {
        stages: run_stages(kind, now),
        indeterminate: true,
        ..JobCard::default()
    };
    card.title = match now {
        Some(DOWNLOADING) => match downloads.count {
            Some((number, of)) => format!("Downloading {number} of {of}"),
            None => "Downloading packages".to_string(),
        },
        Some(VERIFYING) => "Checking downloads are genuine".to_string(),
        Some(3) => match counted {
            Some(progress) => format!("{doing} {} of {}", progress.current, progress.total),
            None => format!("{doing} packages"),
        },
        Some(4) => "Finishing (pacman hooks)".to_string(),
        _ => "Checking the list again".to_string(),
    };
    if now == Some(DOWNLOADING) {
        if let Some(item) = downloads.current.and_then(|place| items.get(place)) {
            card.panel.now_line = format!("Now: {}", item.package.name);
            if item.download_size > 0 {
                card.panel.now_line.push(' ');
                card.panel
                    .now_line
                    .push_str(&format_size(item.download_size));
            }
        }
        if let Some((percent, text)) = &downloads.bar {
            card.percent = *percent;
            card.percent_text.clone_from(text);
            card.indeterminate = false;
        } else if let Some(text) = &downloads.so_far {
            // No total: the bar keeps moving and says what has come in.
            card.percent_text.clone_from(text);
        }
    } else if now == Some(3)
        && let Some(percent) = job.install_percent()
    {
        card.percent = percent;
        card.percent_text = format!("{percent} %");
        card.indeterminate = false;
    }
    card
}

/// The running card of a removal (WBS 7.4): a count of the packages gone, no speed and no time left.
pub fn removal_card(job: &Job) -> JobCard {
    let live = &job.live;
    let stages = |now: Option<usize>| {
        [
            "Checking the list again",
            "Removing",
            "Finishing (pacman hooks)",
        ]
        .iter()
        .enumerate()
        .map(|(index, name)| StageView {
            label: (*name).to_string(),
            detail: String::new(),
            state: match now {
                Some(now) if index < now => StageState::Done,
                Some(now) if index == now => StageState::Now,
                _ => StageState::Later,
            },
        })
        .collect()
    };
    if !live.heard() {
        return JobCard {
            title: "Waiting for your password".to_string(),
            body: "Your desktop asks for it. Tidewise never sees your password.".to_string(),
            stages: stages(None),
            ..JobCard::default()
        };
    }
    let progress = job.progress;
    let now = progress.map(|progress| match progress.phase {
        Stage::Checking | Stage::Downloading => 0,
        Stage::Installing => 1,
        Stage::Hooks => 2,
    });
    let mut card = JobCard {
        title: "Removing packages".to_string(),
        hint: "You can close this window; the removal carries on.".to_string(),
        stages: stages(now),
        indeterminate: true,
        ..JobCard::default()
    };
    if let Some(progress) =
        progress.filter(|p| p.phase == Stage::Installing && p.current > 0 && p.total > 0)
    {
        card.percent_text = format!("{} of {}", progress.current, progress.total);
        if let Some(percent) = job.install_percent() {
            card.percent = percent;
            card.indeterminate = false;
        }
    }
    card.panel.now_line = live
        .removing()
        .map(|name| format!("Removing {name}"))
        .unwrap_or_default();
    card.panel.keep_on = true;
    card.panel.status = last_activity(live.quiet_for());
    card.panel.details_open = live.details_open();
    card.panel.details = live.details_text().to_string();
    card
}

/// The helper's download figures, as far as they fit the confirmed list.
#[derive(Debug, Default)]
struct Downloads {
    /// ("12", of "41"): packages that have something to download.
    count: Option<(usize, usize)>,
    /// Place in the confirmed list.
    current: Option<usize>,
    /// Percent and "68.0 MB of 214.0 MB".
    bar: Option<(u8, String)>,
    /// "4.6 MB so far", when no total is known and something has come in.
    so_far: Option<String>,
    /// The bytes have not passed the total, or there is none: the speed and the slow note may be said.
    speed_ok: bool,
    /// A total is known and the bytes fit it: the bar, the percentage and the time left may be shown.
    bar_ok: bool,
    unfinished: bool,
}

impl Downloads {
    /// `review_total`: the figure of the review screen, used until a reading carries the helper's own total.
    fn new(live: &Live, items: &[PlanItem], review_total: Option<u64>) -> Self {
        let Some(Activity::Packages {
            files_done,
            current,
            ..
        }) = live.activity()
        else {
            return Self::default();
        };
        let total = live.total().or(review_total);
        let to_download = items.iter().filter(|item| item.download_size > 0).count();
        // No size at all: a reopened job, whose status has none. Count over the whole list then (to know when it is
        // over), but never say "N of M": a cached package would not be counted, so the count could not reach M.
        let of = if to_download == 0 {
            items.len()
        } else {
            to_download
        };
        let done = usize::try_from(*files_done).unwrap_or(usize::MAX);
        // The highest figure so far, so the bar never goes back; one that went past the confirmed size is not
        // trusted again.
        let bytes = live.downloaded();
        let speed_ok = total.is_none_or(|total| bytes <= total);
        let known = total.filter(|total| *total > 0 && bytes <= *total);
        let bar = known.map(|total| {
            let percent = u128::from(bytes) * 100 / u128::from(total);
            (
                u8::try_from(percent).unwrap_or(100),
                format!("{} of {}", format_size(bytes), format_size(total)),
            )
        });
        Self {
            count: (to_download > 0 && done <= of).then(|| (done.saturating_add(1).min(of), of)),
            current: current.and_then(|place| usize::try_from(place).ok()),
            bar,
            so_far: (total.is_none() && bytes > 0)
                .then(|| format!("{} so far", format_size(bytes))),
            speed_ok,
            bar_ok: known.is_some(),
            unfinished: done < of,
        }
    }
}

/// What is left of the download, in words (decision 0019): never seconds, minutes to the nearest, whole hours without
/// "0 min".
pub fn time_left_text(seconds: u64) -> String {
    if seconds < 60 {
        return "Less than a minute left to download".to_string();
    }
    let minutes = seconds.saturating_add(30) / 60;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("About {minutes} min left to download"),
        (hours, 0) => format!("About {hours} h left to download"),
        (hours, minutes) => format!("About {hours} h {minutes} min left to download"),
    }
}

fn last_activity(seconds: u64) -> String {
    match seconds {
        0 | 1 => "Last activity now".to_string(),
        2..60 => format!("Last activity {seconds} s ago"),
        _ => format!("Last activity {} min ago", seconds / 60),
    }
}

fn slow_note(speed: u64, since_data: u64) -> String {
    let when = match since_data {
        0 | 1 => "just now".to_string(),
        seconds => format!("{seconds} s ago"),
    };
    format!(
        "Your connection is slow right now (about {}/s). This can take a long time, but nothing is stuck: \
         pacman last received data {when}.",
        format_size(speed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_helper_protocol::{Event, ListBytes, OutputLine, Progress, RepoName};
    use tidewise_pacman::{PackageRef, Role};

    /// One note for install, update and removal cards, so it names no one of the three.
    #[test]
    fn the_skipped_check_note_reads_right_on_every_job() {
        assert_eq!(
            check_note(&[Notice::RemovalCheckSkipped]),
            "Tidewise couldn't check afterwards what pacman changed, because it couldn't read the installed list. \
             Apps shows what is installed now."
        );
        assert_eq!(check_note(&[Notice::AuditEntryNotWritten]), "");
    }

    fn item(name: &str, download_size: u64) -> PlanItem {
        PlanItem {
            package: PackageRef {
                repo: "extra".to_string(),
                name: name.to_string(),
            },
            version: "2-1".to_string(),
            role: Role::Update,
            installed_version: None,
            download_size,
            installed_size: 1,
            installed_size_text: "1 B".to_string(),
            current_size: None,
        }
    }

    /// Two packages to download (214 MB in all) and one already in the cache.
    fn items() -> Vec<PlanItem> {
        vec![
            item("openssl", 4_000_000),
            item("cached", 0),
            item("firefox", 210_000_000),
        ]
    }

    const TOTAL: u64 = 214_000_000;

    fn card(job: &Job, kind: JobKind) -> JobCard {
        job_card(job, kind, &items(), Some(TOTAL))
    }

    fn job(events: Vec<Event>) -> Job {
        let mut job = Job::new(1);
        for event in events {
            job.event(event);
        }
        job
    }

    fn progress(phase: Stage) -> Event {
        Event::Progress(Progress {
            phase,
            current: 0,
            total: 3,
        })
    }

    fn packages(bytes: u64, files_done: u32, current: Option<u32>) -> Event {
        Event::Activity(Activity::Packages {
            bytes,
            files_done,
            current,
            total: None,
        })
    }

    fn labels(card: &JobCard) -> Vec<(&str, StageState, &str)> {
        card.stages
            .iter()
            .map(|s| (s.label.as_str(), s.state, s.detail.as_str()))
            .collect()
    }

    #[test]
    fn the_notes_are_worded_as_on_the_board() {
        assert_eq!(KEEP_ON, "Keep this computer on until this finishes.");
        assert_eq!(
            KEEP_ON_DETAIL,
            "Don't restart, shut down or log out; your desktop may not warn you. Leave a laptop lid open."
        );
        assert_eq!(
            NO_DATA,
            "No new data for 30 seconds. pacman may be trying another mirror; if none answers, it stops and \
             Tidewise will tell you."
        );
    }

    #[test]
    fn a_watched_job_that_has_said_nothing_yet_is_not_waiting_for_a_password() {
        let card = card(&Job::watched(1), JobKind::Update);
        assert_eq!(card.title, "Checking the list again");
        assert!(card.panel.keep_on);
    }

    #[test]
    fn without_any_download_size_the_count_is_over_the_whole_list() {
        // A reopened job: the status has no sizes.
        let sizeless = vec![item("openssl", 0), item("zsh", 0), item("firefox", 0)];
        let job = job(vec![
            progress(Stage::Downloading),
            packages(5_000, 1, Some(2)),
        ]);
        let card = job_card(&job, JobKind::Update, &sizeless, None);
        // Decision 0019: no sizes, no "N of M" (a cached package would never be counted, so it could not reach M).
        assert_eq!(card.title, "Downloading packages");
        assert_eq!(card.panel.now_line, "Now: firefox");
        assert!(card.indeterminate);
        assert_eq!(card.percent_text, "5 kB so far");
    }

    #[test]
    fn nothing_but_the_wait_before_the_helper_speaks() {
        let card = card(&Job::new(1), JobKind::Install);
        assert_eq!(card.title, "Waiting for your password");
        assert_eq!(
            card.panel,
            JobPanel::default(),
            "no note before the password"
        );
    }

    #[test]
    fn the_keep_on_note_is_on_every_card_once_the_helper_speaks() {
        for events in [
            vec![progress(Stage::Checking)],
            vec![Event::Step(Step::CheckingChoices)],
            vec![progress(Stage::Downloading)],
            vec![progress(Stage::Installing)],
            vec![progress(Stage::Hooks)],
        ] {
            let card = card(&job(events), JobKind::Install);
            assert!(card.panel.keep_on, "{}", card.title);
            assert_eq!(card.panel.status, "Last activity now");
        }
    }

    #[test]
    fn an_updates_checks_are_named_with_each_list() {
        use StageState::{Done, Later, Now};
        let lists = |extra_done| {
            Event::Activity(Activity::Lists(vec![
                ListBytes {
                    repo: RepoName::new("core").unwrap(),
                    bytes: 130_000,
                    done: true,
                },
                ListBytes {
                    repo: RepoName::new("extra").unwrap(),
                    bytes: 3_100_000,
                    done: extra_done,
                },
            ]))
        };
        let mut job = job(vec![
            progress(Stage::Checking),
            Event::Step(Step::GettingLists),
        ]);
        let waiting = card(&job, JobKind::Update);
        assert_eq!(waiting.title, "Getting today's package lists");
        assert!(waiting.indeterminate);
        assert_eq!(labels(&waiting)[0], ("Getting package lists", Now, ""));

        job.event(lists(false));
        assert_eq!(
            labels(&card(&job, JobKind::Update)),
            [
                ("core", Done, ""),
                ("extra", Now, "3.1 MB"),
                ("Reading package details", Later, ""),
                ("Checking for choices", Later, ""),
            ]
        );
        job.event(Event::Step(Step::ReadingDetails));
        let reading = card(&job, JobKind::Update);
        assert_eq!(reading.title, "Reading package details");
        assert_eq!(labels(&reading)[1], ("extra", Done, ""));
        assert_eq!(labels(&reading)[2], ("Reading package details", Now, ""));

        job.event(Event::Step(Step::CheckingAgain));
        let again = card(&job, JobKind::Update);
        assert_eq!(again.title, "Checking the list again");
        assert_eq!(labels(&again).len(), 5);
    }

    #[test]
    fn an_installs_checks_have_no_lists() {
        use StageState::{Done, Now};
        let job = job(vec![
            progress(Stage::Checking),
            Event::Step(Step::CheckingChoices),
        ]);
        let card = card(&job, JobKind::Install);
        assert_eq!(card.title, "Checking for choices");
        assert_eq!(
            labels(&card),
            [
                ("Reading package details", Done, ""),
                ("Checking for choices", Now, ""),
            ]
        );
    }

    #[test]
    fn a_download_is_counted_named_and_measured_against_the_confirmed_size() {
        use StageState::{Done, Later, Now};
        let job = job(vec![
            progress(Stage::Checking),
            packages(68_000_000, 1, Some(2)),
        ]);
        let card = card(&job, JobKind::Update);
        assert_eq!(
            card.title, "Downloading 2 of 2",
            "the cached one is not counted"
        );
        assert_eq!(card.panel.now_line, "Now: firefox 210.0 MB");
        assert_eq!(card.percent_text, "68.0 MB of 214.0 MB");
        assert_eq!((card.percent, card.indeterminate), (31, false));
        assert_eq!(
            labels(&card),
            [
                ("Checking the list again", Done, ""),
                ("Downloading", Now, ""),
                ("Checking downloads are genuine", Later, ""),
                ("Updating", Later, ""),
                ("Finishing (pacman hooks)", Later, ""),
            ]
        );
    }

    #[test]
    fn figures_that_do_not_fit_the_confirmed_list_are_never_shown() {
        // More bytes than were confirmed.
        let over = card(
            &job(vec![packages(TOTAL + 1, 0, Some(0))]),
            JobKind::Install,
        );
        assert_eq!((over.indeterminate, over.percent_text.as_str()), (true, ""));
        assert_eq!(over.title, "Downloading 1 of 2");
        // A place that is not in the list, and more files than were to come.
        let outside = card(&job(vec![packages(1, 9, Some(3))]), JobKind::Install);
        assert_eq!(outside.title, "Downloading packages");
        assert_eq!(outside.panel.now_line, "");
        // The helper could not measure.
        let unknown = card(
            &job(vec![
                progress(Stage::Downloading),
                Event::Activity(Activity::Unknown),
            ]),
            JobKind::Install,
        );
        assert_eq!(unknown.title, "Downloading packages");
        assert_eq!(
            (unknown.indeterminate, unknown.percent_text.as_str()),
            (true, "")
        );
        // Nothing was to be downloaded.
        let nothing = job_card(
            &job(vec![packages(5, 0, Some(0))]),
            JobKind::Install,
            &[],
            Some(0),
        );
        assert_eq!(
            (nothing.indeterminate, nothing.percent_text.as_str()),
            (true, "")
        );
    }

    #[test]
    fn verifying_then_installing_move_the_stages_on() {
        let mut job = job(vec![
            packages(TOTAL, 2, None),
            Event::Step(Step::VerifyingDownloads),
        ]);
        let verifying = card(&job, JobKind::Install);
        assert_eq!(verifying.title, "Checking downloads are genuine");
        assert!(verifying.indeterminate);
        assert_eq!(verifying.stages[2].state, StageState::Now);
        job.event(Event::Progress(Progress {
            phase: Stage::Installing,
            current: 2,
            total: 3,
        }));
        let installing = card(&job, JobKind::Install);
        assert_eq!(installing.title, "Installing 2 of 3");
        assert_eq!(installing.stages[3].state, StageState::Now);
        assert_eq!(installing.panel.now_line, "");
    }

    /// Board cards 2 and 4: each stage has its own bar. Within a stage the shown fraction never drops, and it may
    /// start again only together with a new title.
    #[test]
    fn the_bar_never_moves_backwards_and_starts_again_only_with_a_new_stage() {
        let install = |current, total| {
            Event::Progress(Progress {
                phase: Stage::Installing,
                current,
                total,
            })
        };
        let events = vec![
            progress(Stage::Downloading),
            packages(107_000_000, 0, Some(2)),
            packages(40_000_000, 0, Some(2)),
            Event::Activity(Activity::Unknown),
            packages(30_000_000, 0, Some(2)),
            packages(160_500_000, 1, Some(2)),
            progress(Stage::Checking),
            Event::Step(Step::VerifyingDownloads),
            packages(1, 0, None),
            install(0, 3),
            install(2, 3),
            install(1, 3),
            install(2, 9),
            progress(Stage::Downloading),
            install(3, 3),
            progress(Stage::Hooks),
        ];
        let mut job = Job::new(1);
        // The stage that is on, its title, and the last fraction it showed.
        let mut last: Option<(usize, String, Option<u8>)> = None;
        let mut shown = Vec::new();
        for event in events {
            job.event(event);
            let card = card(&job, JobKind::Install);
            let stage = card
                .stages
                .iter()
                .position(|stage| stage.state == StageState::Now)
                .expect("a stage is on");
            let mut fraction = (!card.indeterminate).then_some(card.percent);
            shown.push(fraction);
            if let Some((before, title, high)) = &last {
                assert!(stage >= *before, "back to stage {stage}: {}", card.title);
                if stage == *before {
                    assert!(
                        fraction.is_none() || fraction >= *high,
                        "{}: {fraction:?} after {high:?}",
                        card.title
                    );
                    fraction = fraction.max(*high);
                } else {
                    assert_ne!(&card.title, title);
                }
            }
            last = Some((stage, card.title, fraction));
        }
        let (m, at) = (None, Some);
        assert_eq!(
            shown,
            [
                m,
                at(50),
                at(50),
                m,
                at(50),
                at(75),
                at(75),
                m,
                m,
                m,
                at(33),
                at(33),
                at(33),
                at(33),
                at(66),
                m
            ]
        );
    }

    /// One convention everywhere: `format_size`'s (1 kB = 1,000 bytes). The slow limit is a round number in it, so
    /// the note and the limit agree.
    #[test]
    fn slow_means_under_10_kb_a_second_counted_as_sizes_are_shown() {
        assert_eq!(format_size(10_000), "10 kB");
        let at_limit = card(&downloading(40, |s| s * 10_000), JobKind::Install);
        assert_eq!(at_limit.panel.status, "Last activity now · About 10 kB/s");
        assert_eq!(at_limit.panel.net_note, "");
        let under = card(&downloading(40, |s| s * 9_000), JobKind::Install);
        assert!(
            under.panel.net_note.contains("(about 9 kB/s)"),
            "{}",
            under.panel.net_note
        );
    }

    /// The install bar counts finished packages only: on package n of N it shows (n-1)/N, never 100 % while pacman
    /// is still installing. With one package there is nothing to count, so the bar moves.
    #[test]
    fn the_install_bar_counts_finished_packages_only() {
        let shown = |total: u32| {
            let mut job = Job::new(1);
            (0..=total)
                .map(|current| {
                    job.event(Event::Progress(Progress {
                        phase: Stage::Installing,
                        current,
                        total,
                    }));
                    let card = card(&job, JobKind::Install);
                    assert_eq!(card.indeterminate, card.percent_text.is_empty());
                    let percent = (!card.indeterminate).then_some(card.percent);
                    (card.title, percent)
                })
                .collect::<Vec<_>>()
        };
        let at = |title: &str, percent| (title.to_string(), percent);
        assert_eq!(
            shown(1),
            [
                at("Installing packages", None),
                at("Installing 1 of 1", None)
            ]
        );
        assert_eq!(
            shown(3),
            [
                at("Installing packages", None),
                at("Installing 1 of 3", Some(0)),
                at("Installing 2 of 3", Some(33)),
                at("Installing 3 of 3", Some(66)),
            ]
        );
    }

    /// A job that has been downloading `bytes(second)` for `seconds`.
    fn downloading(seconds: u64, bytes: impl Fn(u64) -> u64) -> Job {
        let mut job = Job::new(1);
        for second in 1..=seconds {
            job.event(packages(bytes(second), 0, Some(0)));
            job.live.tick(second);
        }
        job
    }

    #[test]
    fn the_speed_and_the_notes_are_said_while_downloading() {
        let fast = card(&downloading(10, |s| s * 420_000), JobKind::Install);
        assert_eq!(fast.panel.status, "Last activity now · About 420 kB/s");
        assert_eq!(fast.panel.net_note, "");

        let slow = card(&downloading(40, |s| s * 5_000), JobKind::Install);
        assert_eq!(
            slow.panel.net_note,
            "Your connection is slow right now (about 5 kB/s). This can take a long time, but nothing is \
             stuck: pacman last received data just now."
        );

        let silent = card(&downloading(45, |_| 4096), JobKind::Install);
        assert_eq!(silent.panel.net_note, NO_DATA);
        assert_eq!(silent.panel.status, "Last activity 44 s ago · About 0 B/s");
    }

    #[test]
    fn no_speed_and_no_slow_note_once_the_figures_are_not_trusted_or_the_download_is_over() {
        let over = card(&downloading(40, |s| TOTAL + s * 5_000), JobKind::Install);
        assert_eq!(over.panel.status, "Last activity now");
        assert_eq!(over.panel.net_note, "");

        let mut done = downloading(40, |_| 4096);
        done.event(packages(4096, 2, None));
        done.live.tick(41);
        let done = card(&done, JobKind::Install);
        assert_eq!(done.panel.net_note, "");
        assert!(!done.panel.status.contains("About"));
    }

    #[test]
    fn the_panel_carries_the_details_and_an_error_line_changes_nothing_else() {
        let mut job = job(vec![progress(Stage::Downloading)]);
        let before = card(&job, JobKind::Install);
        job.live.toggle_details();
        let line = "error: failed retrieving file 'x' from m : Operation too slow";
        job.event(Event::Output(OutputLine::from_raw(line)));
        job.live.tick(0);
        let after = card(&job, JobKind::Install);
        assert!(after.panel.details_open);
        assert_eq!(after.panel.details, line);
        assert_eq!((after.title, after.stages), (before.title, before.stages));
    }

    // ---- the total, the speed without one, and the time left (decision 0019) -------------------------------

    #[test]
    fn the_time_left_is_said_in_minutes_and_hours_never_in_seconds() {
        for (seconds, words) in [
            (0, "Less than a minute left to download"),
            (59, "Less than a minute left to download"),
            (60, "About 1 min left to download"),
            (89, "About 1 min left to download"),
            (90, "About 2 min left to download"),
            (3_569, "About 59 min left to download"),
            (3_570, "About 1 h left to download"),
            (3_600, "About 1 h left to download"),
            (3_900, "About 1 h 5 min left to download"),
            (7_200, "About 2 h left to download"),
            (7_260, "About 2 h 1 min left to download"),
            (86_400, "About 24 h left to download"),
        ] {
            assert_eq!(time_left_text(seconds), words, "{seconds} s");
            assert!(!time_left_text(seconds).contains("second"));
        }
    }

    fn reading(bytes: u64, total: Option<u64>) -> Event {
        Event::Activity(Activity::Packages {
            bytes,
            files_done: 0,
            current: Some(0),
            total,
        })
    }

    /// A job found already running (`Job::watched`) that has been downloading `bytes(second)` for `seconds`, every
    /// reading carrying `total`.
    fn watched_downloading(seconds: u64, total: Option<u64>, bytes: impl Fn(u64) -> u64) -> Job {
        let mut job = Job::watched(1);
        job.event(progress(Stage::Downloading));
        for second in 1..=seconds {
            job.event(reading(bytes(second), total));
            job.live.tick(second);
        }
        job
    }

    fn sizeless() -> Vec<PlanItem> {
        vec![item("openssl", 0), item("firefox", 0)]
    }

    #[test]
    fn a_reopened_job_without_a_total_shows_the_speed_and_what_came_in_but_no_time_left() {
        // Status format 1: no total anywhere, no sizes.
        let job = watched_downloading(11, None, |s| s * 420_000);
        let card = job_card(&job, JobKind::Update, &sizeless(), None);
        assert_eq!(card.title, "Downloading packages");
        assert_eq!(
            card.panel.status, "Last activity now · About 420 kB/s",
            "the speed needs no total"
        );
        assert_eq!(card.percent_text, "4.6 MB so far");
        assert!(card.indeterminate, "the bar keeps moving");
        assert_eq!(card.percent, 0);
    }

    #[test]
    fn a_reopened_job_with_the_helpers_total_shows_the_bar_the_speed_and_the_time_left() {
        // Status format 2: the reading carries the total, the items have no sizes.
        let job = watched_downloading(11, Some(42_000_000), |s| s * 420_000);
        let card = job_card(&job, JobKind::Update, &sizeless(), None);
        assert_eq!(card.title, "Downloading packages");
        assert_eq!(card.percent_text, "4.6 MB of 42.0 MB");
        assert_eq!((card.percent, card.indeterminate), (11, false));
        assert_eq!(
            card.panel.status,
            "Last activity now · About 420 kB/s · About 1 min left to download"
        );
    }

    #[test]
    fn a_fresh_card_uses_the_review_figure_until_a_reading_carries_the_total() {
        let mut job = Job::new(1);
        job.event(progress(Stage::Downloading));
        for second in 1..=11 {
            job.event(reading(second * 420_000, None));
            job.live.tick(second);
        }
        let before = job_card(&job, JobKind::Install, &items(), Some(TOTAL));
        assert_eq!(before.percent_text, "4.6 MB of 214.0 MB");
        assert!(
            !before.panel.status.contains("left"),
            "no helper total, no time left: {}",
            before.panel.status
        );
        job.event(reading(11 * 420_000, Some(100_000_000)));
        job.live.tick(12);
        let after = job_card(&job, JobKind::Install, &items(), Some(TOTAL));
        assert_eq!(after.percent_text, "4.6 MB of 100.0 MB");
    }

    #[test]
    fn bytes_past_a_known_total_switch_the_bar_the_speed_and_the_time_left_off() {
        let job = watched_downloading(11, Some(1_000_000), |s| s * 420_000);
        let card = job_card(&job, JobKind::Update, &sizeless(), None);
        assert_eq!(card.panel.status, "Last activity now");
        assert_eq!((card.percent_text.as_str(), card.indeterminate), ("", true));
    }

    #[test]
    fn the_slow_note_and_installing_take_the_time_left_away() {
        let slow = watched_downloading(40, Some(200_000_000), |s| s * 5_000);
        let card = job_card(&slow, JobKind::Update, &sizeless(), None);
        assert!(!card.panel.net_note.is_empty());
        assert!(card.panel.status.contains("About 5 kB/s"));
        assert!(!card.panel.status.contains("left"), "{}", card.panel.status);

        let mut job = watched_downloading(20, Some(42_000_000), |s| s * 420_000);
        let downloading = job_card(&job, JobKind::Update, &sizeless(), None);
        assert!(downloading.panel.status.contains("left to download"));
        job.event(progress(Stage::Installing));
        job.live.tick(21);
        let installing = job_card(&job, JobKind::Update, &sizeless(), None);
        assert!(!installing.panel.status.contains("left"));
    }
}
