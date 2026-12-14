//! Which archived journal files may be removed for a chosen age (decision 0022, option B). Pure.
//!
//! An archived file goes only if its **last** entry is older than the chosen cutoff. The helper unlinks exactly those
//! files itself, so nothing else is predicted: not what `journalctl --vacuum-*` would do. One plan holds at most
//! `MAX_JOURNAL_FILES`, the oldest first.

use std::path::PathBuf;

use tidewise_names::MAX_JOURNAL_FILES;

/// The ages a person can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Age {
    OneWeek,
    TwoWeeks,
    OneMonth,
}

impl Age {
    pub fn micros(self) -> u64 {
        const DAY: u64 = 86_400_000_000;
        match self {
            Self::OneWeek => 7 * DAY,
            Self::TwoWeeks => 14 * DAY,
            Self::OneMonth => 30 * DAY,
        }
    }
}

/// What is known about a file. Times are microseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Archived {
        head_us: u64,
        tail_us: u64,
    },
    Active {
        head_us: u64,
        tail_us: u64,
    },
    /// Set aside as damaged, or with no readable times: only its name's time is known. Never listed.
    Damaged {
        name_us: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalFile {
    pub path: PathBuf,
    pub disk_bytes: u64,
    pub content: Content,
}

/// A file that would be removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub disk_bytes: u64,
    pub head_us: u64,
    pub tail_us: u64,
}

/// From a first entry to a last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from_us: u64,
    pub to_us: u64,
}

/// What a trim would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrimPlan {
    /// Oldest first.
    pub files: Vec<PlannedFile>,
    pub total_disk_bytes: u64,
    pub removed: Option<Span>,
    /// Of everything that stays and has times.
    pub kept: Option<Span>,
}

/// What may go for `age`, at the time `now_us`.
pub fn plan_trim(files: &[JournalFile], age: Age, now_us: u64) -> TrimPlan {
    let cutoff = now_us.saturating_sub(age.micros());
    let mut plan = TrimPlan::default();
    // Every file that stays and has times.
    let mut kept = Vec::new();
    for file in files {
        match file.content {
            Content::Archived { head_us, tail_us } if tail_us < cutoff => {
                plan.files.push(PlannedFile {
                    path: file.path.clone(),
                    disk_bytes: file.disk_bytes,
                    head_us,
                    tail_us,
                });
            }
            Content::Archived { head_us, tail_us } | Content::Active { head_us, tail_us } => {
                kept.push((head_us, tail_us));
            }
            Content::Damaged { .. } => {}
        }
    }
    plan.files
        .sort_by(|a, b| (a.head_us, &a.path).cmp(&(b.head_us, &b.path)));
    // One request holds no more: the rest wait for the next trim.
    let waiting = plan.files.len().min(MAX_JOURNAL_FILES);
    kept.extend(
        plan.files
            .drain(waiting..)
            .map(|file| (file.head_us, file.tail_us)),
    );
    plan.total_disk_bytes = plan
        .files
        .iter()
        .fold(0, |sum, file| sum.saturating_add(file.disk_bytes));
    plan.removed = span(plan.files.iter().map(|file| (file.head_us, file.tail_us)));
    plan.kept = span(kept.into_iter());
    plan
}

fn span(times: impl Iterator<Item = (u64, u64)>) -> Option<Span> {
    times.fold(None, |span, (head, tail)| {
        let Span { from_us, to_us } = span.unwrap_or(Span {
            from_us: head,
            to_us: tail,
        });
        Some(Span {
            from_us: from_us.min(head),
            to_us: to_us.max(tail),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 3_600_000_000;
    const DAY: u64 = 24 * HOUR;
    const NOW: u64 = 1_000 * DAY;

    /// A time `days` before now.
    fn ago(days: u64) -> u64 {
        NOW - days * DAY
    }

    fn file(name: &str, content: Content) -> JournalFile {
        JournalFile {
            path: name.into(),
            disk_bytes: 8,
            content,
        }
    }

    fn archived(name: &str, head_us: u64, tail_us: u64) -> JournalFile {
        file(name, Content::Archived { head_us, tail_us })
    }

    fn planned(plan: &TrimPlan) -> Vec<&str> {
        plan.files
            .iter()
            .map(|file| file.path.to_str().unwrap())
            .collect()
    }

    fn week(files: &[JournalFile]) -> TrimPlan {
        plan_trim(files, Age::OneWeek, NOW)
    }

    /// The names a plan would remove.
    fn listed(files: &[JournalFile], age: Age, now: u64) -> Vec<String> {
        planned(&plan_trim(files, age, now))
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_file_goes_by_its_last_entry_whatever_the_files_that_stay_began() {
        let files = [
            archived("old", ago(40), ago(30)),
            // Began just after "old" and still holds new entries: it stays, and takes nothing with it.
            archived("long", ago(40) + 1, ago(1)),
        ];
        assert_eq!(listed(&files, Age::OneWeek, NOW), ["old"]);
    }

    #[test]
    fn a_last_entry_at_the_cutoff_stays_and_one_before_it_goes() {
        let files = [
            archived("at", ago(40), ago(7)),
            archived("before", ago(40), ago(7) - 1),
        ];
        assert_eq!(listed(&files, Age::OneWeek, NOW), ["before"]);
    }

    /// Review 8.6 R-02: more old files than one request holds are trimmed in rounds, the oldest first.
    #[test]
    fn at_most_the_oldest_thousand_old_files_are_listed() {
        // Two files share each first entry: the path decides between them. Given newest first.
        let files: Vec<JournalFile> = (0..1_002u64)
            .rev()
            .map(|n| archived(&format!("{n:04}"), ago(30) + n / 2, ago(20)))
            .collect();
        let plan = week(&files);
        let oldest: Vec<String> = (0..1_000).map(|n| format!("{n:04}")).collect();
        assert_eq!(planned(&plan), oldest);
        assert_eq!(plan.total_disk_bytes, 8_000);
        assert_eq!(
            plan.removed,
            Some(Span {
                from_us: ago(30),
                to_us: ago(20)
            })
        );
        // The two that wait for the next round stay, and are said to stay.
        assert_eq!(
            plan.kept,
            Some(Span {
                from_us: ago(30) + 500,
                to_us: ago(20)
            })
        );
    }

    #[test]
    fn a_damaged_file_is_never_listed_and_never_stops_the_plan() {
        let files = [
            archived("a", ago(40), ago(30)),
            archived("stays", ago(20), ago(1)),
            file("broken~", Content::Damaged { name_us: ago(500) }),
        ];
        for age in [Age::OneWeek, Age::TwoWeeks] {
            assert_eq!(listed(&files, age, NOW), ["a"], "{age:?}");
        }
    }

    #[test]
    fn the_ages_are_a_week_two_weeks_and_a_month() {
        assert_eq!(
            [Age::OneWeek, Age::TwoWeeks, Age::OneMonth].map(|age| age.micros() / DAY),
            [7, 14, 30]
        );
    }

    #[test]
    fn the_plan_says_what_it_takes_and_what_stays() {
        let plan = week(&[
            archived("old", ago(40), ago(30)),
            archived("older", ago(60), ago(50)),
            archived("long", ago(20), ago(1)),
        ]);
        assert_eq!(planned(&plan), ["older", "old"]);
        assert_eq!(plan.total_disk_bytes, 16);
        assert_eq!(
            plan.removed,
            Some(Span {
                from_us: ago(60),
                to_us: ago(30)
            })
        );
        assert_eq!(
            plan.kept,
            Some(Span {
                from_us: ago(20),
                to_us: ago(1)
            })
        );
    }

    #[test]
    fn nothing_old_enough_is_a_plan_with_nothing() {
        let plan = week(&[
            archived("new", ago(3), ago(2)),
            file(
                "active",
                Content::Active {
                    head_us: ago(2),
                    tail_us: ago(0),
                },
            ),
            file("broken", Content::Damaged { name_us: ago(500) }),
        ]);
        assert_eq!(planned(&plan), Vec::<&str>::new());
        assert_eq!(plan.removed, None);
        assert_eq!(
            plan.kept,
            Some(Span {
                from_us: ago(3),
                to_us: ago(0)
            })
        );
        // Before 1970 plus the age there is nothing older than the cutoff.
        assert_eq!(
            plan_trim(&[archived("a", 1, 2)], Age::OneMonth, 5).files,
            []
        );
    }

    #[test]
    fn active_files_are_never_listed_and_count_as_kept() {
        let plan = week(&[
            file(
                "active",
                Content::Active {
                    head_us: ago(90),
                    tail_us: ago(80),
                },
            ),
            archived("a", ago(40), ago(30)),
        ]);
        assert_eq!(planned(&plan), ["a"]);
        assert_eq!(
            plan.kept,
            Some(Span {
                from_us: ago(90),
                to_us: ago(80)
            })
        );
    }

    #[test]
    fn files_are_listed_oldest_first() {
        let plan = week(&[
            archived("b", ago(30), ago(29)),
            archived("a", ago(40), ago(39)),
        ]);
        assert_eq!(planned(&plan), ["a", "b"]);
    }
}
