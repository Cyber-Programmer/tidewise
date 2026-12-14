#![no_main]

use std::collections::HashSet;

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

// The trim planner (decision 0022, option B). The input: a byte for the age, two for "now", then 5 bytes a file (kind,
// first entry, how much later the last one is). Whatever they say: the plan is exactly the archived files whose last
// entry is before the cutoff, oldest first; no active or damaged file is ever in it; and its size and date ranges are
// those of the files it lists and of those that stay.
fuzz_target!(|data: &[u8]| {
    let [age, now_low, now_high, rest @ ..] = data else {
        return;
    };
    let age = [Age::OneWeek, Age::TwoWeeks, Age::OneMonth][usize::from(*age % 3)];
    let at = |low: u8, high: u8| u64::from(u16::from_le_bytes([low, high])) * STEP;
    let now = at(*now_low, *now_high);
    let files: Vec<JournalFile> = rest
        .chunks_exact(5)
        .enumerate()
        .map(|(number, chunk)| {
            let head_us = at(chunk[1], chunk[2]);
            let tail_us = head_us + at(chunk[3], chunk[4]) / 4;
            let content = match chunk[0] & 3 {
                0 | 1 => Content::Archived { head_us, tail_us },
                2 => Content::Active { head_us, tail_us },
                _ => Content::Damaged { name_us: head_us },
            };
            JournalFile {
                path: number.to_string().into(),
                disk_bytes: u64::from(chunk[0]),
                content,
            }
        })
        .collect();

    let cutoff = now.saturating_sub(age.micros());
    let plan = plan_trim(&files, age, now);

    let listed: HashSet<_> = plan.files.iter().map(|file| file.path.clone()).collect();
    assert_eq!(listed.len(), plan.files.len());
    let old = |file: &JournalFile| matches!(file.content, Content::Archived { tail_us, .. } if tail_us < cutoff);
    for file in &files {
        assert_eq!(listed.contains(&file.path), old(file));
    }
    assert!(
        plan.files
            .is_sorted_by_key(|file| (file.head_us, file.path.clone()))
    );
    assert_eq!(
        plan.total_disk_bytes,
        files
            .iter()
            .filter(|file| old(file))
            .map(|file| file.disk_bytes)
            .sum::<u64>()
    );
    let times = |wanted: bool| {
        span(
            files
                .iter()
                .filter(|file| old(file) == wanted)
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
