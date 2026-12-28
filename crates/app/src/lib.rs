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

/// The name the window gives the desktop (Wayland app ID, X11 `WM_CLASS`).
pub const APP_ID: &str = "io.github.tidewise";

pub mod apps_model;
pub mod apps_view;
pub mod clean_model;
pub mod clean_run;
pub mod clean_scan;
pub mod clean_view;
pub mod clean_words;
pub mod dropdown;
pub mod error_words;
pub mod failure_words;
pub mod helper_request;
pub mod helper_run;
pub mod install_model;
pub mod install_view;
pub mod installed_watch;
pub mod job;
pub mod job_look;
pub mod job_view;
pub mod list_scroll;
pub mod live;
pub mod open_folder;
pub mod reattach;
pub mod reattach_view;
pub mod refresh_stop;
pub mod remove_model;
pub mod remove_view;
pub mod search_model;
pub mod search_view;
pub mod shown_store;
pub mod size_text;
pub mod storage_browse;
pub mod storage_browse_view;
pub mod storage_cursor;
pub mod storage_largest;
pub mod storage_list;
pub mod storage_model;
pub mod storage_size;
pub mod storage_trash;
pub mod storage_trash_words;
pub mod storage_view;
#[cfg(test)]
mod testing;
pub mod trim_words;
pub mod update_check;
pub mod update_model;
pub mod update_view;
pub mod update_words;
#[cfg(test)]
mod words_walk;

#[cfg(test)]
mod app_id_tests {
    use super::APP_ID;
    use std::path::Path;

    /// A desktop finds a window's icon through the desktop file named like the window (VM 6.8: a "W" icon).
    #[test]
    fn the_window_is_named_like_the_desktop_file_the_package_installs() {
        let entry = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/desktop")
            .join(format!("{APP_ID}.desktop"));
        assert!(entry.is_file(), "no desktop file for the app ID {APP_ID:?}");
        let text = std::fs::read_to_string(entry).expect("the desktop file");
        assert!(
            text.lines().any(|line| line == format!("Icon={APP_ID}")),
            "the desktop file's icon is not named like the app ID {APP_ID:?}"
        );
    }
}
