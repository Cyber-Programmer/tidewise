//! What a watched pacman run sends to the app while it goes (WBS 6.17): progress, steps, download figures and its own
//! lines. All of it is best effort and advisory; nothing here decides how the job ends, and an `error:` line from a
//! run that exits 0 stays just a line.

use tidewise_helper_protocol::{Activity, Event, OutputLine};

use crate::progress::ProgressTracker;

/// Most output lines sent between two ticks (a tick is a second), for each of stdout and stderr, so that a noisy
/// install script cannot crowd the progress out of the queue.
pub const OUTPUT_LINES_PER_TICK: u32 = 100;

/// What the runner saw since it last said something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen<'a> {
    /// A whole line of pacman's stdout, without the new line.
    Stdout(&'a str),
    /// A whole line of pacman's stderr, without the new line.
    Stderr(&'a str),
    /// A second has passed.
    Tick,
}

/// Looks at the download folders once.
pub type Sample = Box<dyn FnMut() -> Option<Activity>>;

/// Turns what one pacman run shows into events.
pub struct Relay<'a> {
    tracker: &'a mut ProgressTracker,
    sample: Option<Sample>,
    /// Output lines still allowed before the next tick.
    stdout_left: u32,
    stderr_left: u32,
    /// Lines left out since the app was last told.
    untold: u32,
    /// Every line the limit kept back, added up for the journal.
    not_shown: &'a mut u32,
}

impl<'a> Relay<'a> {
    /// `sample` is `None` for a run that downloads nothing.
    pub fn new(
        tracker: &'a mut ProgressTracker,
        sample: Option<Sample>,
        not_shown: &'a mut u32,
    ) -> Self {
        Relay {
            tracker,
            sample,
            stdout_left: OUTPUT_LINES_PER_TICK,
            stderr_left: OUTPUT_LINES_PER_TICK,
            untold: 0,
            not_shown,
        }
    }

    /// Call when the run is over: says what is still unsaid.
    pub fn finish(&mut self, on_event: &mut dyn FnMut(Event)) {
        self.tell_what_was_left_out(on_event);
    }

    /// One line of the helper's own: fixed words and a number, nothing of pacman's.
    fn tell_what_was_left_out(&mut self, on_event: &mut dyn FnMut(Event)) {
        let count = std::mem::take(&mut self.untold);
        if count == 0 {
            return;
        }
        let lines = if count == 1 { "line" } else { "lines" };
        let text = format!("({count} {lines} not shown)");
        on_event(Event::Output(OutputLine::from_raw(&text)));
    }

    /// One line for "Show details", if there is anything left of it after cleaning. Past the limit it is counted.
    fn send(&mut self, line: &str, from_stderr: bool, on_event: &mut dyn FnMut(Event)) {
        let line = OutputLine::from_raw(line);
        if line.as_str().is_empty() {
            return;
        }
        let left = if from_stderr {
            &mut self.stderr_left
        } else {
            &mut self.stdout_left
        };
        if *left == 0 {
            self.untold = self.untold.saturating_add(1);
            *self.not_shown = self.not_shown.saturating_add(1);
            return;
        }
        *left -= 1;
        on_event(Event::Output(line));
    }

    pub fn seen(&mut self, seen: Seen<'_>, on_event: &mut dyn FnMut(Event)) {
        match seen {
            // Only stdout drives progress and steps: those are pacman's own headings.
            Seen::Stdout(line) => {
                if let Some(progress) = self.tracker.line(line) {
                    on_event(Event::Progress(progress));
                }
                if let Some(step) = self.tracker.step(line) {
                    on_event(Event::Step(step));
                }
                self.send(line, false, on_event);
            }
            Seen::Stderr(line) => self.send(line, true, on_event),
            Seen::Tick => {
                self.tell_what_was_left_out(on_event);
                self.stdout_left = OUTPUT_LINES_PER_TICK;
                self.stderr_left = OUTPUT_LINES_PER_TICK;
                if self.tracker.downloads_over() {
                    return;
                }
                if let Some(activity) = self.sample.as_mut().and_then(|look| look()) {
                    on_event(Event::Activity(activity));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use tidewise_helper_protocol::{OutputLine, Phase, Progress, Step};

    fn events(relay: &mut Relay<'_>, seen: &[Seen<'_>]) -> Vec<Event> {
        let mut events = Vec::new();
        for one in seen {
            relay.seen(*one, &mut |event| events.push(event));
        }
        events
    }

    fn output(text: &str) -> Event {
        Event::Output(OutputLine::from_raw(text))
    }

    /// A sample that counts how often it was asked.
    fn counting() -> (Sample, Rc<Cell<u64>>) {
        let asked = Rc::new(Cell::new(0));
        let inner = asked.clone();
        let sample: Sample = Box::new(move || {
            inner.set(inner.get() + 1);
            Some(Activity::Packages {
                bytes: inner.get(),
                files_done: 0,
                current: None,
                total: None,
            })
        });
        (sample, asked)
    }

    #[test]
    fn every_line_of_both_streams_is_sent_cleaned_and_a_heading_also_moves_the_progress() {
        let mut tracker = ProgressTracker::new(2);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        let seen = events(
            &mut relay,
            &[
                Seen::Stdout(":: Retrieving packages..."),
                Seen::Stderr("error: failed retrieving file 'x' : Operation too slow."),
                Seen::Stdout("\u{1b}[1mbold\u{1b}[0m\u{202e}"),
                Seen::Stdout(""),
                Seen::Stdout("\u{1b}[2K"),
            ],
        );
        assert_eq!(
            seen,
            vec![
                Event::Progress(Progress {
                    phase: Phase::Downloading,
                    current: 0,
                    total: 2
                }),
                output(":: Retrieving packages..."),
                output("error: failed retrieving file 'x' : Operation too slow."),
                output("bold"),
            ]
        );
    }

    #[test]
    fn the_check_of_the_downloads_is_a_step() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        let seen = events(&mut relay, &[Seen::Stdout("checking keyring...")]);
        assert_eq!(
            seen,
            vec![
                Event::Step(Step::VerifyingDownloads),
                output("checking keyring...")
            ]
        );
    }

    #[test]
    fn each_tick_looks_at_the_downloads_until_they_are_over() {
        let mut tracker = ProgressTracker::new(1);
        let (sample, asked) = counting();
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, Some(sample), &mut hidden);
        let seen = events(&mut relay, &[Seen::Tick, Seen::Tick]);
        assert_eq!(seen.len(), 2);
        assert!(matches!(seen.first(), Some(Event::Activity(_))));
        events(
            &mut relay,
            &[Seen::Stdout("checking keyring..."), Seen::Tick, Seen::Tick],
        );
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_tick_with_nothing_to_say_sends_nothing() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, Some(Box::new(|| None)), &mut hidden);
        assert_eq!(events(&mut relay, &[Seen::Tick]), vec![]);
    }

    #[test]
    fn a_flood_of_lines_is_cut_for_each_stream_until_the_next_tick() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        let limit = OUTPUT_LINES_PER_TICK as usize;
        let mut flood = vec![Seen::Stdout("noise"); limit + 50];
        flood.extend(vec![Seen::Stderr("error: noise"); limit + 50]);
        assert_eq!(events(&mut relay, &flood).len(), 2 * limit);
        assert_eq!(events(&mut relay, &[Seen::Stdout("more")]), vec![]);
        assert_eq!(
            events(&mut relay, &[Seen::Tick, Seen::Stdout("more")]),
            vec![
                output(&format!("({} lines not shown)", 101)),
                output("more")
            ]
        );
    }

    #[test]
    fn lines_cut_by_the_limit_still_move_the_progress() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        let flood = vec![Seen::Stdout("noise"); OUTPUT_LINES_PER_TICK as usize];
        events(&mut relay, &flood);
        assert_eq!(
            events(
                &mut relay,
                &[Seen::Stdout(":: Processing package changes...")]
            ),
            vec![Event::Progress(Progress {
                phase: Phase::Installing,
                current: 0,
                total: 1
            })]
        );
    }

    // ---- what the limit kept back (WBS 6.17, review of the helper part) ------------------------------------

    /// `finish`'s events.
    fn finished(relay: &mut Relay<'_>) -> Vec<Event> {
        let mut events = Vec::new();
        relay.finish(&mut |event| events.push(event));
        events
    }

    #[test]
    fn after_a_burst_one_line_says_how_many_were_not_shown() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        let limit = OUTPUT_LINES_PER_TICK as usize;
        let mut flood = vec![Seen::Stdout("noise"); limit + 50];
        flood.extend(vec![Seen::Stderr("error: noise"); limit + 7]);
        events(&mut relay, &flood);
        assert_eq!(
            events(&mut relay, &[Seen::Tick]),
            vec![output("(57 lines not shown)")]
        );
        assert_eq!(events(&mut relay, &[Seen::Tick]), vec![]);
        assert_eq!(finished(&mut relay), vec![]);
        assert_eq!(hidden, 57);
    }

    #[test]
    fn the_end_of_a_run_says_it_too_once() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        events(
            &mut relay,
            &vec![Seen::Stdout("noise"); OUTPUT_LINES_PER_TICK as usize + 1],
        );
        assert_eq!(finished(&mut relay), vec![output("(1 line not shown)")]);
        assert_eq!(finished(&mut relay), vec![]);
        assert_eq!(hidden, 1);
    }

    #[test]
    fn a_line_with_nothing_to_show_is_not_counted_as_left_out() {
        let mut tracker = ProgressTracker::new(1);
        let mut hidden = 0;
        let mut relay = Relay::new(&mut tracker, None, &mut hidden);
        let mut flood = vec![Seen::Stdout("noise"); OUTPUT_LINES_PER_TICK as usize];
        flood.extend([Seen::Stdout(""), Seen::Stdout("\u{1b}[2K")]);
        events(&mut relay, &flood);
        assert_eq!(finished(&mut relay), vec![]);
        assert_eq!(hidden, 0);
    }
}
