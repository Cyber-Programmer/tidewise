//! The running-job card, the same for an install and a system update (WBS 6.17). No Slint types.

use crate::install_view::{StageState, StageView};
use crate::job::Job;
use tidewise_helper_protocol::Phase as Stage;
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
}

pub const NO_DATA: &str = "No new data for 30 seconds. pacman may be trying another mirror; if none answers, it stops and Tidewise will tell you.";

/// `items` and `download_total` are the confirmed list and its download size: the figures the helper's are
/// measured against, and never trusted beyond (review 6.17 R-06).
pub fn job_card(job: &Job, kind: JobKind, items: &[PlanItem], download_total: u64) -> JobCard {
    let _ = (items, download_total);
    let doing = kind.doing();
    // The helper's four phases, in order.
    let stages = [
        (Stage::Checking, "Checking the list again"),
        (Stage::Downloading, "Downloading packages"),
        (Stage::Installing, doing),
        (Stage::Hooks, "Finishing (pacman hooks)"),
    ];
    let now = job
        .progress
        .and_then(|progress| stages.iter().position(|(s, _)| *s == progress.phase));
    let mut card = JobCard {
        stages: stages
            .iter()
            .enumerate()
            .map(|(index, (_, name))| StageView {
                label: (*name).to_string(),
                detail: String::new(),
                state: match now {
                    Some(now) if index < now => StageState::Done,
                    Some(now) if index == now => StageState::Now,
                    _ => StageState::Later,
                },
            })
            .collect(),
        ..JobCard::default()
    };
    let Some(progress) = job.progress else {
        card.title = "Waiting for your password".to_string();
        card.body = "Your desktop asks for it. Tidewise never sees your password.".to_string();
        return card;
    };
    card.title = match progress.phase {
        Stage::Checking => "Checking the list again".to_string(),
        Stage::Downloading => "Downloading packages".to_string(),
        Stage::Installing if progress.current > 0 => {
            format!("{doing} {} of {}", progress.current, progress.total)
        }
        Stage::Installing => format!("{doing} packages"),
        Stage::Hooks => "Finishing (pacman hooks)".to_string(),
    };
    card.percent = job.percent;
    if job.has_real_percent() {
        card.percent_text = format!("{} %", job.percent);
    } else {
        card.indeterminate = true;
    }
    card.hint = format!("{doing} can't be stopped halfway. Keep Tidewise open until it's done.");
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_helper_protocol::{
        Activity, Event, ListBytes, OutputLine, Progress, RepoName, Step,
    };
    use tidewise_pacman::{PackageRef, Role};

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
        job_card(job, kind, &items(), TOTAL)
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
        })
    }

    fn labels(card: &JobCard) -> Vec<(&str, StageState, &str)> {
        card.stages
            .iter()
            .map(|s| (s.label.as_str(), s.state, s.detail.as_str()))
            .collect()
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
            0,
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
}
