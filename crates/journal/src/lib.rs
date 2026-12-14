//! The systemd journal for the Cleaner (WBS 8.6, decision 0022): which archived files are older than a chosen age.
//! Depends only on our own names and folder-rule crates; the root helper uses the same planner, works the list out again and unlinks those files itself.
//! Nothing here removes anything. File names are read by `tidewise-names`, which the protocol uses too.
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
mod plan;
mod read;
#[cfg(test)]
mod testing;

pub use header::{Header, HeaderError, parse_header};
pub use plan::{Age, Content, JournalFile, PlannedFile, Span, TrimPlan, plan_trim};
pub use read::{
    CantRead, HEADER_LIMIT, HeaderFailure, JOURNAL_ROOTS, Journal, parse_machine_id, read_header,
    read_journal, read_journal_with,
};
pub use tidewise_names::{JournalName, Owner, parse_journal_name};
