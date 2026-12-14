//! The systemd journal for the Cleaner (WBS 8.6, decision 0022): which archived files are older than a chosen age, and
//! which of them `journalctl --vacuum-time` can be trusted to remove. No dependencies; the root helper will use the
//! same planner and compute the list again. Nothing here removes anything.
//!
//! Library code must not panic, so clippy forbids `unwrap`, `expect`, indexing and `panic!` here (tests may still use
//! them).
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

mod header;
mod name;
mod plan;
mod read;
#[cfg(test)]
mod testing;

pub use header::{Header, HeaderError, parse_header};
pub use name::{JournalName, Owner, parse_journal_name};
pub use plan::{
    Age, Content, JournalFile, MARGIN_US, PlannedFile, Refusal, Span, TrimPlan, plan_trim,
};
pub use read::{
    CantRead, HEADER_LIMIT, HeaderFailure, JOURNAL_ROOTS, Journal, parse_machine_id, read_journal,
    read_journal_with,
};
