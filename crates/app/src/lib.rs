//! The testable part of the Tidewise app: view models that turn pacman data into the values a screen shows.
//!
//! No Slint types live here, so everything can be unit-tested. Library code must not panic, so clippy
//! forbids `unwrap`, `expect`, indexing and `panic!` here (tests may still use them).
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

pub mod apps_model;
pub mod apps_view;
pub mod error_words;
pub mod failure_words;
pub mod helper_request;
pub mod helper_run;
pub mod install_model;
pub mod install_view;
pub mod job;
pub mod job_look;
pub mod job_view;
pub mod list_scroll;
pub mod live;
pub mod reattach;
pub mod reattach_view;
pub mod refresh_stop;
pub mod search_model;
pub mod search_view;
pub mod shown_store;
pub mod size_text;
#[cfg(test)]
mod testing;
pub mod update_check;
pub mod update_model;
pub mod update_view;
pub mod update_words;
