//! What a running job has said so far, beyond its stage: the part of the work, download figures and pacman's lines
//! (WBS 6.17). No Slint, no clock of its own: time comes in through `tick`. Everything here is best effort and none
//! of it ever says how the job ended.

use std::collections::VecDeque;
use tidewise_helper_protocol::{Activity, Event, ListBytes, Step};

/// Most pacman lines kept for "Show details". Older ones drop off.
pub const DETAILS_LINES: usize = 300;

/// Speed is averaged over this long: pacman writes in 4 KiB steps, so a shorter window jumps about.
const SPEED_WINDOW: u64 = 30;
/// No speed before this much to go on.
const SPEED_AFTER: u64 = 5;
/// 10 kB/s, in the units sizes are shown in (`size_text::format_size`: 1 kB = 1,000 bytes).
const SLOW_BYTES_PER_SECOND: u64 = 10_000;
const NO_DATA_AFTER: u64 = 30;
/// Readings come once a second; after this long without one, nothing is claimed about the download.
const STILL_ARRIVING: u64 = 3;
/// No time left before this much speed to go on.
const TIME_LEFT_AFTER: u64 = 10;
/// The time left is worked out again at most this often.
const TIME_LEFT_EVERY: u64 = 10;
/// A longer time replaces the one shown only if it is more than this many percent longer.
const RISE_PERCENT: u64 = 20;
/// More than a day left is not said.
const MOST_TIME_LEFT: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Live {
    heard: bool,
    step: Option<Step>,
    verifying: bool,
    lists: Vec<ListBytes>,
    activity: Option<Activity>,
    packages_seen: bool,
    downloaded: u64,
    lines: VecDeque<String>,
    details_open: bool,
    details_text: String,
    meter: Meter,
    /// What the helper's package readings say the job will fetch (decision 0019).
    total: Option<u64>,
    /// Seconds left, as last worked out; `None` while any rule for saying it fails.
    time_left: Option<u64>,
    /// The second `time_left` was last worked out.
    time_left_at: u64,
}

/// The timing. `pending_*` say what arrived since the last tick; the tick gives it its time.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Meter {
    now: u64,
    pending_news: bool,
    pending_reading: bool,
    pending_growth: bool,
    news_at: u64,
    reading_at: u64,
    grew_at: u64,
    /// The latest download figure, `None` if there is none or it is unknown.
    bytes: Option<u64>,
    /// `true`: package lists, `false`: packages.
    lists: bool,
    /// (second, figure), oldest first, reaching back `SPEED_WINDOW` seconds.
    samples: VecDeque<(u64, u64)>,
}

impl Live {
    /// The package of pacman's latest `removing <name>...` line.
    pub fn removing(&self) -> Option<&str> {
        self.lines.iter().rev().find_map(|line| {
            line.strip_prefix("removing ")?
                .strip_suffix("...")
                .filter(|name| !name.contains(' '))
        })
    }

    pub fn event(&mut self, event: &Event) {
        // The result comes through the end of the run, not through here.
        if matches!(event, Event::Finished(_)) {
            return;
        }
        self.heard = true;
        // The same reading again, once a second, is not news.
        self.meter.pending_news |=
            !matches!(event, Event::Activity(new) if Some(new) == self.activity.as_ref());
        match event {
            Event::Step(step) => {
                self.step = Some(*step);
                self.verifying |= *step == Step::VerifyingDownloads;
            }
            Event::Activity(activity) => {
                if let Activity::Lists(lists) = activity {
                    self.merge(lists);
                }
                if let Activity::Packages { bytes, total, .. } = activity {
                    self.packages_seen = true;
                    self.downloaded = self.downloaded.max(*bytes);
                    // A reading without a total does not take back the one before.
                    self.total = total.or(self.total);
                }
                self.activity = Some(activity.clone());
                self.measure(activity);
            }
            Event::Output(line) => {
                self.lines.push_back(line.as_str().to_string());
                while self.lines.len() > DETAILS_LINES {
                    self.lines.pop_front();
                }
            }
            Event::Progress(_)
            | Event::Notice(_)
            | Event::Freed(_)
            | Event::RemovedFiles(_)
            | Event::FolderSkipped(_)
            | Event::Finished(_) => {}
        }
    }

    fn measure(&mut self, activity: &Activity) {
        let (bytes, lists) = match activity {
            Activity::Packages { bytes, .. } => (Some(*bytes), false),
            Activity::Lists(_) => {
                let sum = self
                    .lists
                    .iter()
                    .fold(0u64, |sum, list| sum.saturating_add(list.bytes));
                (Some(sum), true)
            }
            Activity::Unknown => (None, false),
        };
        let meter = &mut self.meter;
        // Another download, or none: what was measured says nothing about it.
        if meter.bytes.is_none() || bytes.is_none() || meter.lists != lists {
            meter.samples.clear();
            meter.pending_growth = true;
        } else if bytes > meter.bytes {
            meter.pending_growth = true;
        }
        meter.bytes = bytes;
        meter.lists = lists;
        meter.pending_reading = true;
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

    /// For a job found already running: it is past the password, whatever it has said.
    pub fn mark_heard(&mut self) {
        self.heard = true;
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

    /// Package downloads were reported at some point, whatever came since.
    pub fn packages_seen(&self) -> bool {
        self.packages_seen
    }

    /// The highest package byte figure so far: what the bar shows, so that it cannot go back.
    pub fn downloaded(&self) -> u64 {
        self.downloaded
    }

    /// Once a second while the job runs. `now`: seconds since the helper's first word.
    pub fn tick(&mut self, now: u64) {
        let meter = &mut self.meter;
        meter.now = now;
        if std::mem::take(&mut meter.pending_news) {
            meter.news_at = now;
        }
        if std::mem::take(&mut meter.pending_growth) {
            meter.grew_at = now;
        }
        if std::mem::take(&mut meter.pending_reading) {
            meter.reading_at = now;
        }
        if let Some(bytes) = meter.bytes {
            meter.samples.push_back((now, bytes));
            let from = now.saturating_sub(SPEED_WINDOW);
            // Keep the newest sample that is a whole window old, so that the window can be full.
            while meter.samples.get(1).is_some_and(|(at, _)| *at <= from) {
                meter.samples.pop_front();
            }
        }
        self.measure_time_left();
        self.snapshot();
    }

    /// Seconds since the helper last said anything new.
    pub fn quiet_for(&self) -> u64 {
        self.meter.now.saturating_sub(self.meter.news_at)
    }

    /// Seconds since the download figure last grew.
    pub fn since_data(&self) -> u64 {
        self.meter.now.saturating_sub(self.meter.grew_at)
    }

    /// Figures are known and the last reading is recent.
    fn arriving(&self) -> bool {
        self.meter.bytes.is_some()
            && self.meter.now.saturating_sub(self.meter.reading_at) <= STILL_ARRIVING
    }

    /// (bytes gained, seconds) between the oldest and the newest sample.
    fn span(&self) -> Option<(u64, u64)> {
        let (first, last) = (self.meter.samples.front()?, self.meter.samples.back()?);
        let seconds = last.0.saturating_sub(first.0);
        (self.arriving() && seconds > 0).then(|| (last.1.saturating_sub(first.1), seconds))
    }

    /// Bytes a second over the last 30 s, once there are 5 s to go on and figures are still arriving.
    pub fn speed(&self) -> Option<u64> {
        let (bytes, seconds) = self.span()?;
        (seconds >= SPEED_AFTER).then(|| bytes / seconds)
    }

    /// `speed`, if it stayed under 10 kB/s over a full 30 s.
    pub fn slow_speed(&self) -> Option<u64> {
        let (_, seconds) = self.span()?;
        self.speed()
            .filter(|speed| seconds >= SPEED_WINDOW && *speed < SLOW_BYTES_PER_SECOND)
    }

    /// 30 s without a new byte while figures are still arriving.
    pub fn no_data(&self) -> bool {
        self.arriving() && self.since_data() >= NO_DATA_AFTER
    }

    /// The total the helper's package readings carry: bytes this job will fetch. `None` until one does.
    pub fn total(&self) -> Option<u64> {
        self.total
    }

    /// Seconds left of the package download (decision 0019), or `None`. Said only while packages download, after 10 s
    /// of speed readings, with a total the bytes have not passed, never while the slow or no-data note shows, and
    /// never for more than a day. It is worked out again at most every 10 s from the speed over the last 30 s; a
    /// shorter time replaces the one shown at once, a longer one only if it is over 20 % longer.
    pub fn time_left(&self) -> Option<u64> {
        self.time_left
    }

    fn measure_time_left(&mut self) {
        let now = self.meter.now;
        let figures = match (self.total, self.span(), self.speed()) {
            (Some(total), Some((_, seconds)), Some(speed))
                if !self.meter.lists
                    && seconds >= TIME_LEFT_AFTER
                    && speed > 0
                    && self.downloaded <= total
                    && !self.no_data()
                    && self.slow_speed().is_none() =>
            {
                Some((total - self.downloaded, speed))
            }
            _ => None,
        };
        let Some((left, speed)) = figures else {
            self.time_left = None;
            return;
        };
        if self.time_left.is_some() && now.saturating_sub(self.time_left_at) < TIME_LEFT_EVERY {
            return;
        }
        self.time_left_at = now;
        let fresh = left.div_ceil(speed);
        self.time_left = match self.time_left {
            _ if fresh > MOST_TIME_LEFT => None,
            Some(shown)
                if fresh > shown
                    && fresh.saturating_mul(100) <= shown.saturating_mul(100 + RISE_PERCENT) =>
            {
                Some(shown)
            }
            _ => Some(fresh),
        };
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

    fn downloading(bytes: u64) -> Event {
        Event::Activity(Activity::Packages {
            bytes,
            files_done: 0,
            current: Some(0),
            total: None,
        })
    }

    /// One reading and one tick for each second, `bytes(second)` being the figure at that second.
    fn run(live: &mut Live, seconds: std::ops::RangeInclusive<u64>, bytes: impl Fn(u64) -> u64) {
        for second in seconds {
            live.event(&downloading(bytes(second)));
            live.tick(second);
        }
    }

    #[test]
    fn the_last_activity_is_something_new_not_the_same_figure_again() {
        let mut live = Live::default();
        run(&mut live, 1..=4, |_| 100);
        assert_eq!(live.quiet_for(), 3, "only the first reading was new");
        live.event(&line("checking keyring..."));
        live.tick(5);
        assert_eq!(live.quiet_for(), 0);
        live.tick(7);
        assert_eq!(live.quiet_for(), 2);
    }

    #[test]
    fn the_speed_is_averaged_over_the_last_30_seconds() {
        let mut live = Live::default();
        run(&mut live, 1..=5, |s| s * 70_000);
        assert_eq!(live.speed(), None, "only 4 s to go on");
        live.event(&downloading(6 * 70_000));
        live.tick(6);
        assert_eq!(live.speed(), Some(70_000));
        // Fast at first, then 4 KiB every 8 s: the fast part leaves the window.
        run(&mut live, 7..=100, |s| 420_000 + (s - 6) / 8 * 4096);
        assert!(live.speed().unwrap() < 1000, "{:?}", live.speed());
        assert_eq!(live.slow_speed(), live.speed());
        assert!(!live.no_data(), "a step every 8 s is data");
        assert!(live.since_data() < 8);
    }

    #[test]
    fn about_70_kb_a_second_is_not_slow_and_slow_needs_30_seconds() {
        let mut live = Live::default();
        run(&mut live, 1..=60, |s| s * 70_000);
        assert_eq!(live.slow_speed(), None);
        let mut live = Live::default();
        run(&mut live, 1..=30, |s| s * 1000);
        assert_eq!(live.slow_speed(), None, "29 s");
        run(&mut live, 31..=31, |s| s * 1000);
        assert_eq!(live.slow_speed(), Some(1000));
    }

    #[test]
    fn no_data_after_30_seconds_without_a_new_byte() {
        let mut live = Live::default();
        run(&mut live, 1..=30, |_| 4096);
        assert!(!live.no_data());
        assert_eq!(live.since_data(), 29);
        run(&mut live, 31..=31, |_| 4096);
        assert!(live.no_data());
        run(&mut live, 32..=32, |_| 8192);
        assert!(!live.no_data());
    }

    #[test]
    fn nothing_is_claimed_once_the_figures_stop_arriving_or_are_unknown() {
        let mut live = Live::default();
        run(&mut live, 1..=40, |_| 4096);
        for second in 41..=44 {
            live.tick(second);
        }
        assert!(!live.no_data(), "no reading for 4 s");
        assert_eq!((live.speed(), live.slow_speed()), (None, None));

        let mut live = Live::default();
        run(&mut live, 1..=40, |_| 4096);
        live.event(&Event::Activity(Activity::Unknown));
        live.tick(41);
        assert!(!live.no_data());
        assert_eq!((live.speed(), live.slow_speed()), (None, None));
    }

    #[test]
    fn lists_are_measured_together_and_packages_start_afresh() {
        let mut live = Live::default();
        for second in 1..=10 {
            live.event(&Event::Activity(Activity::Lists(vec![
                list("core", second * 100, false),
                list("extra", second * 900, false),
            ])));
            live.tick(second);
        }
        assert_eq!(live.speed(), Some(1000));
        run(&mut live, 11..=12, |_| 50);
        assert_eq!(live.speed(), None, "another download");
        assert_eq!(live.since_data(), 1);
    }

    // ---- time left (decision 0019) -----------------------------------------------------------------------

    fn downloading_of(bytes: u64, total: Option<u64>) -> Event {
        Event::Activity(Activity::Packages {
            bytes,
            files_done: 0,
            current: Some(0),
            total,
        })
    }

    /// Like `run`, with every reading carrying `total`.
    fn run_to(
        live: &mut Live,
        seconds: std::ops::RangeInclusive<u64>,
        total: Option<u64>,
        bytes: impl Fn(u64) -> u64,
    ) {
        for second in seconds {
            live.event(&downloading_of(bytes(second), total));
            live.tick(second);
        }
    }

    const BIG: u64 = 1_000_000_000;

    #[test]
    fn the_total_is_the_latest_one_a_reading_carried() {
        let mut live = Live::default();
        assert_eq!(live.total(), None);
        live.event(&downloading_of(10, None));
        assert_eq!(live.total(), None);
        live.event(&downloading_of(20, Some(140_086)));
        assert_eq!(live.total(), Some(140_086));
        // A reading without one does not take it back.
        live.event(&downloading_of(30, None));
        assert_eq!(live.total(), Some(140_086));
        live.event(&downloading_of(40, Some(150_000)));
        assert_eq!(live.total(), Some(150_000));
    }

    #[test]
    fn time_left_waits_for_10_seconds_of_readings_and_is_looked_at_every_10_seconds() {
        let mut live = Live::default();
        run_to(&mut live, 1..=10, Some(42_000_000), |s| s * 420_000);
        assert_eq!(live.time_left(), None, "9 s of readings");
        run_to(&mut live, 11..=11, Some(42_000_000), |s| s * 420_000);
        // 42,000,000 - 4,620,000 left, at 420,000 a second.
        assert_eq!(live.time_left(), Some(89));
        run_to(&mut live, 12..=20, Some(42_000_000), |s| s * 420_000);
        assert_eq!(live.time_left(), Some(89), "not looked at again yet");
        run_to(&mut live, 21..=21, Some(42_000_000), |s| s * 420_000);
        assert_eq!(live.time_left(), Some(79));
    }

    #[test]
    fn a_shorter_time_is_taken_at_once_at_the_next_look() {
        let mut live = Live::default();
        run_to(&mut live, 1..=40, Some(BIG), |s| s * 420_000);
        let faster = |s: u64| 40 * 420_000 + (s - 40) * 840_000;
        run_to(&mut live, 41..=41, Some(BIG), faster);
        let before = live.time_left().unwrap();
        run_to(&mut live, 42..=50, Some(BIG), faster);
        assert_eq!(live.time_left(), Some(before), "between two looks");
        run_to(&mut live, 51..=51, Some(BIG), faster);
        assert!(live.time_left().unwrap() < before, "{before}");
    }

    #[test]
    fn a_longer_time_is_taken_only_when_it_is_over_20_percent_longer() {
        // Only a little slower (340 kB/s after 420 kB/s): about 6 % longer, so the number stays.
        let mut live = Live::default();
        run_to(&mut live, 1..=40, Some(BIG), |s| s * 420_000);
        let little = |s: u64| 40 * 420_000 + (s - 40) * 340_000;
        run_to(&mut live, 41..=41, Some(BIG), little);
        let shown = live.time_left().unwrap();
        run_to(&mut live, 42..=51, Some(BIG), little);
        assert_eq!(live.time_left(), Some(shown));

        // Much slower (100 kB/s): about 35 % longer, so it goes up.
        let mut live = Live::default();
        run_to(&mut live, 1..=40, Some(BIG), |s| s * 420_000);
        let much = |s: u64| 40 * 420_000 + (s - 40) * 100_000;
        run_to(&mut live, 41..=41, Some(BIG), much);
        let shown = live.time_left().unwrap();
        run_to(&mut live, 42..=51, Some(BIG), much);
        assert!(live.time_left().unwrap() > shown * 12 / 10, "{shown}");
    }

    #[test]
    fn no_time_left_when_the_figures_stop_arriving_or_the_download_is_over() {
        let mut live = Live::default();
        run_to(&mut live, 1..=20, Some(42_000_000), |s| s * 420_000);
        assert!(live.time_left().is_some());
        // Installing has begun: no more readings.
        for second in 21..=24 {
            live.tick(second);
        }
        assert_eq!(live.time_left(), None);

        let mut live = Live::default();
        run_to(&mut live, 1..=20, Some(42_000_000), |s| s * 420_000);
        live.event(&Event::Activity(Activity::Unknown));
        live.tick(21);
        assert_eq!(live.time_left(), None, "the figures are unknown");
    }

    #[test]
    fn no_time_left_while_the_slow_note_or_the_no_data_note_shows() {
        // 5 kB/s: slow once there are 30 s to go on.
        let mut live = Live::default();
        run_to(&mut live, 1..=29, Some(200_000_000), |s| s * 5_000);
        assert!(live.time_left().is_some(), "29 s: not slow yet");
        run_to(&mut live, 30..=31, Some(200_000_000), |s| s * 5_000);
        assert!(live.slow_speed().is_some());
        assert_eq!(live.time_left(), None);

        // Not one new byte for 30 s.
        let mut live = Live::default();
        run_to(&mut live, 1..=20, Some(BIG), |s| s * 420_000);
        run_to(&mut live, 21..=50, Some(BIG), |_| 20 * 420_000);
        assert!(live.no_data());
        assert_eq!(live.time_left(), None);
    }

    #[test]
    fn no_time_left_without_a_total_or_past_it_or_over_a_day() {
        let mut live = Live::default();
        run_to(&mut live, 1..=20, None, |s| s * 420_000);
        assert_eq!(live.time_left(), None, "no total");

        let mut live = Live::default();
        run_to(&mut live, 1..=20, Some(3_000_000), |s| s * 420_000);
        assert_eq!(live.time_left(), None, "more bytes than the total");

        // Exactly 24 h is shown, a second more is not.
        let mut live = Live::default();
        run_to(&mut live, 1..=11, Some(8_641_100_000), |s| s * 100_000);
        assert_eq!(live.time_left(), Some(86_400));
        let mut live = Live::default();
        run_to(&mut live, 1..=11, Some(8_641_200_000), |s| s * 100_000);
        assert_eq!(live.time_left(), None, "86,401 s");
    }
}
