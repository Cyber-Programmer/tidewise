//! The running-job card, the same for an install and a system update (WBS 6.17). No Slint types.

use crate::install_view::{StageState, StageView};
use crate::job::Job;
use tidewise_helper_protocol::Phase as Stage;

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
}

pub fn job_card(job: &Job, kind: JobKind) -> JobCard {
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
