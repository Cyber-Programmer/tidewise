#![no_main]

use std::collections::HashSet;
use std::path::PathBuf;

use libfuzzer_sys::fuzz_target;
use tidewise_journal::{Age, Content, JournalFile, Span, plan_trim};

/// A quarter of an hour, so that times fall close to each other and to the cutoff.
const STEP: u64 = 900_000_000;

fn span(times: Vec<(u64, u64)>) -> Option<Span> {
    Some(Span {
        from_us: times.iter().map(|times| times.0).min()?,
        to_us: times.iter().map(|times| times.1).max()?,
    })
}

/// The most files one plan lists. Written out here, so a changed number in the planner shows.
const MOST: usize = 1_000;

// The trim planner (decision 0022, option B). The input: a byte for the age, two for "now", one for how often the files
// are repeated (so a short input can pass the cap), then 5 bytes a file (kind, first entry, how much later the last one
// is). Whatever they say: the plan is the oldest min(n, 1000) of the n archived files whose last entry is before the
// cutoff, ordered by first entry and path; no active or damaged file is ever in it; and its size and date ranges are
// those of the files it lists and of those that stay.
fuzz_target!(|data: &[u8]| {
    let [age, now_low, now_high, copies, rest @ ..] = data else {
        return;
    };
    let age = [Age::OneWeek, Age::TwoWeeks, Age::OneMonth][usize::from(*age % 3)];
    let at = |low: u8, high: u8| u64::from(u16::from_le_bytes([low, high])) * STEP;
    let now = at(*now_low, *now_high);
    let chunks: Vec<&[u8]> = rest.chunks_exact(5).collect();
    let files: Vec<JournalFile> = (0..=usize::from(*copies % 4))
        .flat_map(|copy| chunks.iter().map(move |chunk| (copy, chunk)))
        .enumerate()
        .map(|(number, (copy, chunk))| {
            let head_us = at(chunk[1], chunk[2]);
            let tail_us = head_us + at(chunk[3], chunk[4]) / 4;
            let content = match chunk[0] & 3 {
                0 | 1 => Content::Archived { head_us, tail_us },
                2 => Content::Active { head_us, tail_us },
                _ => Content::Damaged { name_us: head_us },
            };
            JournalFile {
                path: format!("{number}-{copy}").into(),
                disk_bytes: u64::from(chunk[0]),
                content,
            }
        })
        .collect();

    let cutoff = now.saturating_sub(age.micros());
    let plan = plan_trim(&files, age, now);

    let mut old: Vec<(u64, &PathBuf, u64)> = files
        .iter()
        .filter_map(|file| match file.content {
            Content::Archived { head_us, tail_us } if tail_us < cutoff => {
                Some((head_us, &file.path, file.disk_bytes))
            }
            _ => None,
        })
        .collect();
    old.sort();
    old.truncate(MOST);
    assert_eq!(
        plan.files.iter().map(|file| &file.path).collect::<Vec<_>>(),
        old.iter().map(|old| old.1).collect::<Vec<_>>()
    );
    assert_eq!(
        plan.total_disk_bytes,
        old.iter().map(|old| old.2).sum::<u64>()
    );
    let listed: HashSet<&PathBuf> = old.iter().map(|old| old.1).collect();
    assert_eq!(listed.len(), plan.files.len());
    let times = |wanted: bool| {
        span(
            files
                .iter()
                .filter(|file| listed.contains(&file.path) == wanted)
                .filter_map(|file| match file.content {
                    Content::Archived { head_us, tail_us }
                    | Content::Active { head_us, tail_us } => Some((head_us, tail_us)),
                    Content::Damaged { .. } => None,
                })
                .collect(),
        )
    };
    assert_eq!(plan.removed, times(true));
    assert_eq!(plan.kept, times(false));
});
