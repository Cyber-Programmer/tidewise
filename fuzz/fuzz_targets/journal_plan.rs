#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use tidewise_journal::{Age, Content, JournalFile, MARGIN_US, Refusal, plan_trim};

/// A quarter of an hour, so that times fall close to each other and to the margin.
const STEP: u64 = 900_000_000;

// The trim planner (decision 0022). The input: a byte for the age, two for "now", then 7 bytes a file (kind, first
// entry, last entry, the name's time). Whatever they say: every listed file's last entry is before the cutoff; the
// vacuum point is after every listed file's start and before every staying archived file's; a damaged file the point
// would reach refuses the trim.
fuzz_target!(|data: &[u8]| {
    let [age, now_low, now_high, rest @ ..] = data else {
        return;
    };
    let age = [Age::OneWeek, Age::TwoWeeks, Age::OneMonth][usize::from(*age % 3)];
    let at = |low: u8, high: u8| u64::from(u16::from_le_bytes([low, high])) * STEP;
    let now = at(*now_low, *now_high);
    let files: Vec<JournalFile> = rest
        .chunks_exact(7)
        .enumerate()
        .map(|(number, chunk)| {
            let head_us = at(chunk[1], chunk[2]);
            let tail_us = head_us + at(chunk[3], chunk[4]) / 4;
            // Mostly the name agrees with the entries.
            let name_us = if chunk[0] & 4 == 0 {
                head_us
            } else {
                at(chunk[5], chunk[6])
            };
            let content = match chunk[0] & 3 {
                0 | 1 => Content::Archived {
                    head_us,
                    tail_us,
                    name_us,
                },
                2 => Content::Active { head_us, tail_us },
                _ => Content::Damaged { name_us },
            };
            JournalFile {
                path: number.to_string().into(),
                disk_bytes: 1,
                content,
            }
        })
        .collect();

    let cutoff = now.saturating_sub(age.micros());
    let plan = match plan_trim(&files, age, now) {
        Ok(plan) => plan,
        Err(Refusal::DamagedWouldGo(reached)) => {
            assert!(!reached.is_empty());
            for path in reached {
                assert!(files.iter().any(
                    |file| file.path == path && matches!(file.content, Content::Damaged { .. })
                ));
            }
            return;
        }
    };
    let listed: HashSet<_> = plan.files.iter().map(|file| file.path.clone()).collect();
    assert_eq!(listed.len(), plan.files.len());
    let Some(point) = plan.vacuum_point_us else {
        assert!(plan.files.is_empty() && plan.vacuum_age_secs.is_none());
        return;
    };
    assert!(!plan.files.is_empty());
    assert!(point < now);
    let age_secs = plan.vacuum_age_secs.unwrap_or(0);
    assert!(age_secs >= age.micros() / 1_000_000);
    for file in &files {
        match file.content {
            Content::Archived {
                head_us,
                tail_us,
                name_us,
            } => {
                if listed.contains(&file.path) {
                    assert!(tail_us < cutoff);
                    assert!(head_us.max(name_us) + MARGIN_US <= point);
                } else {
                    assert!(point + MARGIN_US <= head_us.min(name_us));
                }
            }
            Content::Active { .. } => assert!(!listed.contains(&file.path)),
            Content::Damaged { name_us } => {
                assert!(!listed.contains(&file.path));
                assert!(name_us >= point + MARGIN_US);
            }
        }
    }
});
