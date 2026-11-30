//! What a running job has said so far, beyond its stage: the part of the work, download figures and pacman's lines
//! (WBS 6.17). No Slint, no clock of its own: time comes in through `tick`. Everything here is best effort and none
//! of it ever says how the job ended.

use std::collections::VecDeque;
use tidewise_helper_protocol::{Activity, Event, ListBytes, Step};

/// Most pacman lines kept for "Show details". Older ones drop off.
pub const DETAILS_LINES: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Live {
    heard: bool,
    step: Option<Step>,
    verifying: bool,
    lists: Vec<ListBytes>,
    activity: Option<Activity>,
    lines: VecDeque<String>,
    details_open: bool,
    details_text: String,
}

impl Live {
    pub fn event(&mut self, event: &Event) {
        // The result comes through the end of the run, not through here.
        if matches!(event, Event::Finished(_)) {
            return;
        }
        self.heard = true;
        match event {
            Event::Step(step) => {
                self.step = Some(*step);
                self.verifying |= *step == Step::VerifyingDownloads;
            }
            Event::Activity(activity) => {
                if let Activity::Lists(lists) = activity {
                    self.merge(lists);
                }
                self.activity = Some(activity.clone());
            }
            Event::Output(line) => {
                self.lines.push_back(line.as_str().to_string());
                while self.lines.len() > DETAILS_LINES {
                    self.lines.pop_front();
                }
            }
            Event::Progress(_) | Event::Notice(_) | Event::Finished(_) => {}
        }
    }

    fn merge(&mut self, lists: &[ListBytes]) {
        for new in lists {
            match self.lists.iter_mut().find(|old| old.repo == new.repo) {
                Some(old) => {
                    old.bytes = old.bytes.max(new.bytes);
                    old.done |= new.done;
                }
                None => self.lists.push(new.clone()),
            }
        }
    }

    /// The helper has said something, so the password was given.
    pub fn heard(&self) -> bool {
        self.heard
    }

    pub fn step(&self) -> Option<Step> {
        self.step
    }

    /// pacman said it is checking keys or package files.
    pub fn verifying(&self) -> bool {
        self.verifying
    }

    /// The package lists seen downloading, one entry per repository, in the order first seen.
    pub fn lists(&self) -> &[ListBytes] {
        &self.lists
    }

    /// The latest download figures.
    pub fn activity(&self) -> Option<&Activity> {
        self.activity.as_ref()
    }

    /// Once a second while the job runs. `now`: seconds since the helper's first word.
    pub fn tick(&mut self, _now: u64) {
        self.snapshot();
    }

    pub fn toggle_details(&mut self) {
        self.details_open = !self.details_open;
        self.snapshot();
    }

    fn snapshot(&mut self) {
        self.details_text = if self.details_open {
            self.lines
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
    }

    pub fn details_open(&self) -> bool {
        self.details_open
    }

    /// pacman's lines as of the last tick (or since the panel was opened), newest last. Empty while closed, so lines
    /// arriving behind a closed panel change nothing on screen (review 6.17 R-04).
    pub fn details_text(&self) -> &str {
        &self.details_text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_helper_protocol::{Notice, OutputLine, Phase, Progress, RepoName};

    fn line(text: &str) -> Event {
        Event::Output(OutputLine::from_raw(text))
    }

    fn list(repo: &str, bytes: u64, done: bool) -> ListBytes {
        ListBytes {
            repo: RepoName::new(repo).unwrap(),
            bytes,
            done,
        }
    }

    #[test]
    fn any_event_means_the_helper_has_spoken() {
        for event in [
            Event::Progress(Progress {
                phase: Phase::Checking,
                current: 0,
                total: 1,
            }),
            Event::Step(Step::ReadingDetails),
            Event::Activity(Activity::Unknown),
            line("x"),
            Event::Notice(Notice::AuditEntryNotWritten),
        ] {
            let mut live = Live::default();
            assert!(!live.heard());
            live.event(&event);
            assert!(live.heard(), "{event:?}");
        }
    }

    #[test]
    fn the_latest_step_and_activity_are_kept_and_verifying_stays() {
        let mut live = Live::default();
        live.event(&Event::Step(Step::GettingLists));
        assert_eq!(live.step(), Some(Step::GettingLists));
        assert!(!live.verifying());
        live.event(&Event::Step(Step::VerifyingDownloads));
        live.event(&Event::Step(Step::CheckingAgain));
        assert!(live.verifying(), "latched");
        live.event(&Event::Activity(Activity::Unknown));
        assert_eq!(live.activity(), Some(&Activity::Unknown));
    }

    #[test]
    fn a_repeated_repository_is_one_entry_with_its_largest_figure() {
        let mut live = Live::default();
        live.event(&Event::Activity(Activity::Lists(vec![
            list("core", 100, false),
            list("core", 90, false),
            list("extra", 5, false),
        ])));
        live.event(&Event::Activity(Activity::Lists(vec![list(
            "core", 130, true,
        )])));
        assert_eq!(
            live.lists(),
            [list("core", 130, true), list("extra", 5, false)]
        );
    }

    #[test]
    fn details_keep_the_last_300_lines_and_show_them_only_when_open() {
        let mut live = Live::default();
        for n in 0..DETAILS_LINES + 2 {
            live.event(&line(&format!("line {n}")));
        }
        live.tick(1);
        assert_eq!(live.details_text(), "", "closed");
        live.toggle_details();
        assert!(live.details_open());
        let lines: Vec<&str> = live.details_text().lines().collect();
        assert_eq!(lines.len(), DETAILS_LINES);
        assert_eq!(lines.first(), Some(&"line 2"));
        assert_eq!(lines.last(), Some(&"line 301"));

        // The helper's own count of dropped lines is shown as it comes.
        live.event(&line("(50 lines not shown)"));
        assert!(
            !live.details_text().contains("not shown"),
            "refreshed once a second, not per line"
        );
        live.tick(2);
        assert_eq!(
            live.details_text().lines().last(),
            Some("(50 lines not shown)")
        );

        live.toggle_details();
        assert!(!live.details_open());
        assert_eq!(live.details_text(), "");
    }
}
