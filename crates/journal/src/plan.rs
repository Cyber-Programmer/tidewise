//! Which archived journal files may be removed for a chosen age, and the age to give `journalctl --vacuum-time`
//! (decision 0022). Pure.
//!
//! journalctl judges a file by its **first** entry, so a file goes only if its **last** entry is older than the chosen
//! cutoff, and only if the vacuum point stays clear of every file that must stay.

use std::path::PathBuf;

/// Kept clear on each side of the vacuum point, since journalctl works out the limit when it runs: one hour.
pub const MARGIN_US: u64 = 3_600_000_000;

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
        /// The first entry's time as the name holds it, which journalctl goes by.
        name_us: u64,
    },
    Active {
        head_us: u64,
        tail_us: u64,
    },
    /// Set aside as damaged, or with no readable times: only its name's time is known.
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

/// What a trim would do. With no files there is nothing to remove, and no point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrimPlan {
    /// Oldest first.
    pub files: Vec<PlannedFile>,
    pub total_disk_bytes: u64,
    pub removed: Option<Span>,
    /// Of everything that stays and has times.
    pub kept: Option<Span>,
    /// journalctl is to remove the files that begin before this.
    pub vacuum_point_us: Option<u64>,
    /// The same as `--vacuum-time=<seconds>s` from now.
    pub vacuum_age_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// journalctl would remove these files, whose content nobody has seen.
    DamagedWouldGo(Vec<PathBuf>),
}

/// An archived file and the two times it is judged by: with a name and entries that disagree, a file to remove
/// counts from the later one and a file that stays from the earlier one.
struct Candidate<'a> {
    file: &'a JournalFile,
    head_us: u64,
    tail_us: u64,
    latest_start: u64,
    earliest_start: u64,
}

/// What may go for `age`, at the time `now_us`.
pub fn plan_trim(files: &[JournalFile], age: Age, now_us: u64) -> Result<TrimPlan, Refusal> {
    let cutoff = now_us.saturating_sub(age.micros());
    let mut old = Vec::new();
    // Every file that stays and has times.
    let mut kept = Vec::new();
    // The vacuum point has to stay below this: the start of the earliest archived file that stays.
    let mut limit = cutoff;
    for file in files {
        match file.content {
            Content::Archived {
                head_us,
                tail_us,
                name_us,
            } => {
                let candidate = Candidate {
                    file,
                    head_us,
                    tail_us,
                    latest_start: head_us.max(name_us),
                    earliest_start: head_us.min(name_us),
                };
                if tail_us < cutoff {
                    old.push(candidate);
                } else {
                    limit = limit.min(candidate.earliest_start);
                    kept.push((head_us, tail_us));
                }
            }
            Content::Active { head_us, tail_us } => kept.push((head_us, tail_us)),
            Content::Damaged { .. } => {}
        }
    }

    // Leave out, latest first, every file too close to the limit; each one left out lowers it.
    old.sort_by_key(|candidate| candidate.latest_start);
    while let Some(last) = old.pop() {
        if last.latest_start.saturating_add(2 * MARGIN_US) <= limit {
            old.push(last);
            break;
        }
        limit = limit.min(last.earliest_start);
        kept.push((last.head_us, last.tail_us));
    }

    let mut plan = TrimPlan {
        kept: span(kept.into_iter()),
        ..TrimPlan::default()
    };
    let Some(newest) = old.last() else {
        return Ok(plan);
    };
    // Halfway, so both sides keep at least the margin.
    let point = newest.latest_start + (limit - newest.latest_start) / 2;

    let reached: Vec<PathBuf> = files
        .iter()
        .filter(|file| {
            matches!(file.content, Content::Damaged { name_us }
                if name_us < point.saturating_add(MARGIN_US))
        })
        .map(|file| file.path.clone())
        .collect();
    if !reached.is_empty() {
        return Err(Refusal::DamagedWouldGo(reached));
    }

    plan.removed = span(old.iter().map(|c| (c.head_us, c.tail_us)));
    plan.files = old
        .iter()
        .map(|candidate| PlannedFile {
            path: candidate.file.path.clone(),
            disk_bytes: candidate.file.disk_bytes,
            head_us: candidate.head_us,
            tail_us: candidate.tail_us,
        })
        .collect();
    plan.files
        .sort_by(|a, b| (a.head_us, &a.path).cmp(&(b.head_us, &b.path)));
    plan.total_disk_bytes = plan
        .files
        .iter()
        .fold(0, |sum, file| sum.saturating_add(file.disk_bytes));
    plan.vacuum_point_us = Some(point);
    // `point` is at or before the cutoff, so this is at least the chosen age; rounding down is the safe side.
    plan.vacuum_age_secs = Some((now_us - point) / 1_000_000);
    Ok(plan)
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
        file(
            name,
            Content::Archived {
                head_us,
                tail_us,
                name_us: head_us,
            },
        )
    }

    fn planned(plan: &TrimPlan) -> Vec<&str> {
        plan.files
            .iter()
            .map(|file| file.path.to_str().unwrap())
            .collect()
    }

    fn week(files: &[JournalFile]) -> TrimPlan {
        plan_trim(files, Age::OneWeek, NOW).unwrap()
    }

    /// The point is after every listed file's first entry and before every staying one's.
    fn assert_between(plan: &TrimPlan, last_listed_head: u64, first_kept_head: u64) {
        let point = plan.vacuum_point_us.unwrap();
        assert!(last_listed_head + HOUR <= point && point + HOUR <= first_kept_head);
        assert_eq!(plan.vacuum_age_secs, Some((NOW - point) / 1_000_000));
    }

    /// The names a plan would remove.
    fn listed(files: &[JournalFile], age: Age, now: u64) -> Vec<String> {
        plan_trim(files, age, now)
            .map(|plan| planned(&plan).into_iter().map(str::to_string).collect())
            .unwrap_or_default()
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
    fn a_file_goes_by_its_last_entry_not_its_first() {
        let files = [
            archived("old", ago(40), ago(30)),
            // journalctl would remove this one for any cutoff after its first entry.
            archived("long", ago(20), ago(1)),
        ];
        let plan = week(&files);
        assert_eq!(planned(&plan), ["old"]);
        assert_between(&plan, ago(40), ago(20));
        assert_eq!(plan.total_disk_bytes, 8);
        assert_eq!(
            plan.removed,
            Some(Span {
                from_us: ago(40),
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
    fn a_file_too_close_to_a_staying_one_is_left_out() {
        let stays = archived("stays", ago(20), ago(1));
        let near = archived("near", ago(20) - 2 * HOUR + 1, ago(25));
        let plan = week(&[
            archived("far", ago(40), ago(30)),
            near.clone(),
            stays.clone(),
        ]);
        assert_eq!(planned(&plan), ["far"]);
        // Exactly two hours before is far enough.
        let just = archived("just", ago(20) - 2 * HOUR, ago(25));
        let plan = week(&[just, stays.clone()]);
        assert_eq!(planned(&plan), ["just"]);
        assert_between(&plan, ago(20) - 2 * HOUR, ago(20));
    }

    #[test]
    fn leaving_one_out_can_leave_out_the_one_before_it() {
        let stays = ago(20);
        let second = stays - HOUR;
        let third = second - HOUR;
        let plan = week(&[
            archived("a", ago(40), ago(39)),
            archived("third", third, third + 1),
            archived("second", second, second + 1),
            archived("stays", stays, ago(1)),
        ]);
        assert_eq!(planned(&plan), ["a"]);
        assert_between(&plan, ago(40), third);
    }

    /// The journal keeps the system's and each user's files apart; their times overlap.
    #[test]
    fn a_long_user_file_holds_back_the_system_files_that_begin_after_it() {
        let plan = week(&[
            archived("system-1", ago(60), ago(50)),
            archived("user-long", ago(45), ago(2)),
            archived("system-2", ago(40), ago(30)),
        ]);
        assert_eq!(planned(&plan), ["system-1"]);
        assert_between(&plan, ago(60), ago(45));
    }

    #[test]
    fn with_nothing_to_hold_it_back_the_point_is_before_the_cutoff() {
        let plan = week(&[archived("a", ago(40), ago(30))]);
        assert_eq!(planned(&plan), ["a"]);
        assert_between(&plan, ago(40), ago(7));
    }

    #[test]
    fn a_name_that_disagrees_with_the_entries_is_taken_the_careful_way() {
        let odd = |name: &str, head: u64, name_us: u64, tail: u64| {
            file(
                name,
                Content::Archived {
                    head_us: head,
                    tail_us: tail,
                    name_us,
                },
            )
        };
        // Listed only if both times are clear of the staying file, and a staying file counts from its earlier one.
        let plan = week(&[
            odd("named-late", ago(50), ago(10), ago(40)),
            archived("old", ago(60), ago(55)),
            odd("stays", ago(20), ago(30), ago(1)),
        ]);
        assert_eq!(planned(&plan), ["old"]);
        assert_between(&plan, ago(60), ago(30));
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
        assert_eq!(
            (plan.vacuum_point_us, plan.vacuum_age_secs, plan.removed),
            (None, None, None)
        );
        assert_eq!(
            plan.kept,
            Some(Span {
                from_us: ago(3),
                to_us: ago(0)
            })
        );
        // Before 1970 plus the age there is nothing older than the cutoff.
        assert_eq!(
            plan_trim(&[archived("a", 1, 2)], Age::OneMonth, 5)
                .unwrap()
                .files,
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
    fn a_damaged_file_the_vacuum_would_remove_refuses_the_whole_trim() {
        let files = |name_us| {
            vec![
                archived("a", ago(40), ago(30)),
                archived("stays", ago(20), ago(1)),
                file("broken~", Content::Damaged { name_us }),
            ]
        };
        let refused = Err(Refusal::DamagedWouldGo(vec!["broken~".into()]));
        assert_eq!(plan_trim(&files(ago(500)), Age::OneWeek, NOW), refused);
        // The point is at day 30 here; a file within the margin after it could still be reached.
        assert_eq!(plan_trim(&files(ago(30)), Age::OneWeek, NOW), refused);
        assert_eq!(
            plan_trim(&files(ago(30) + HOUR - 1), Age::OneWeek, NOW),
            refused
        );
        // Clear of the point it is ignored.
        let plan = plan_trim(&files(ago(30) + HOUR), Age::OneWeek, NOW).unwrap();
        assert_eq!(planned(&plan), ["a"]);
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
